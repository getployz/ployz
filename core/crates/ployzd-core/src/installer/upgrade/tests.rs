//! Upgrade attempt and worker contracts against fake systemd.

#![expect(clippy::disallowed_methods, reason = "tests spawn their own fixtures")]

use std::{
    convert::Infallible,
    task::{Context, Poll},
};

use ployz_core::{
    CapabilityName, ContractDescription, MachineId, MachineVersion, OpaquePayload, PROTOCOL_MAJOR,
    RpcResponse,
};
use tokio::net::UnixListener;
use tokio_stream::wrappers::UnixListenerStream;

use super::super::test_support::{fixture, run_contract_child_with_environment, write_script};
use super::super::tests::{create_installation_fixture, write_existing_daemon};
use super::*;

const CONTRACT_CASE: &str = "PLOYZ_UPGRADE_CONTRACT_CASE";
const CONTRACT_ROOT: &str = "PLOYZ_UPGRADE_CONTRACT_ROOT";
const WORKER_CASE: &str = "PLOYZ_UPGRADE_WORKER_CASE";

/// systemd for one fake daemon. `restart` starts whatever `bin/ployzd` is installed as a new
/// main process, whose `/proc` entry links that executable as the kernel's would. A version
/// with a `broken-<version>` marker never becomes active; one with `crashing-<version>` runs
/// under a new main PID whenever asked.
const SYSTEMCTL: &str = r#"root="$PLOYZ_INSTALLER_CONTRACT_ROOT"
echo "$*" >> "$root/systemctl.log"
start() {
  pid=1000
  if [ -f "$root/main-pid" ]; then read -r pid < "$root/main-pid"; fi
  pid=$((pid + 1))
  /bin/mkdir -p "$root/proc/$pid"
  /bin/ln "$root/bin/ployzd" "$root/proc/$pid/exe"
  "$root/bin/ployzd" version > "$root/running-version"
  echo "$pid" > "$root/main-pid"
}
version=none
if [ -f "$root/running-version" ]; then read -r version < "$root/running-version"; fi
case "$1" in
  restart) start ;;
  is-active)
    case "$3" in
      ployz-volume-plugin.*) [ -e "$root/active-$3" ] || exit 3 ;;
      *) if [ -e "$root/broken-$version" ]; then exit 3; fi ;;
    esac ;;
  show)
if [ -e "$root/crashing-$version" ]; then start; fi
read -r pid < "$root/main-pid"; echo "$pid" ;;
esac"#;

const RESET_FENCE_IPTABLES: &str = r#"root="$PLOYZ_INSTALLER_CONTRACT_ROOT"
echo "iptables $*" >> "$root/iptables.log"
case "$*" in
  *"-C DOCKER-USER -o ployz -j PLOYZ-RETIRED") [ ! -e "$root/unhooked" ] ;;
  *"-D DOCKER-USER -o ployz -j PLOYZ-RETIRED") : > "$root/unhooked" ;;
  *"-L PLOYZ-RETIRED") [ ! -e "$root/unchained" ] ;;
  *"-F PLOYZ-RETIRED") ;;
  *"-X PLOYZ-RETIRED") [ -e "$root/unhooked" ] && : > "$root/unchained" ;;
  *) exit 1 ;;
esac"#;

#[test]
fn a_channel_that_resolves_to_the_running_release_installs_nothing() {
    // #2888: `upgrade stable` on a newer beta reinstalled it and restarted the daemon.
    let version = |value: &str| MachineVersion::parse(value).unwrap();
    let running = version("0.3.0-beta.7");
    for channel in [MachineRelease::Stable, MachineRelease::Beta] {
        assert!(already_installed(&channel, Some(&running), &running));
        assert!(!already_installed(
            &channel,
            Some(&running),
            &version("0.3.0")
        ));
        assert!(!already_installed(&channel, None, &running));
    }
    // An exact version reinstalls on request, as a repair.
    assert!(!already_installed(
        &MachineRelease::Exact(running.clone()),
        Some(&running),
        &running
    ));
}

#[tokio::test]
async fn worker_rejects_nonstandard_paths_before_reading_local_state() {
    let root = tempfile::Builder::new()
        .prefix("ployzd-upgrade-worker-paths-")
        .tempdir()
        .unwrap();
    let data_dir = root.path().join("data");
    let run_dir = root.path().join("run");

    let error = run_worker(MachineUpgradeAttemptId::random(), &data_dir, &run_dir)
        .await
        .unwrap_err();

    assert!(matches!(error, Error::NonstandardPaths(_)));
    assert!(!data_dir.exists());
    assert!(!run_dir.exists());
}

/// NIC-980: a resend's readiness record raced the next upgrade's acceptance and overwrote
/// its receipt, leaving `.upgrade-active` naming an attempt nothing would clear.
#[test]
fn a_readiness_record_waits_for_the_installation_lock() {
    let root = tempfile::tempdir().unwrap();
    let data_dir = root.path().join("data");
    let run_dir = root.path().join("run");
    let version = MachineVersion::parse("0.5.0").unwrap();
    let stored = StoredAttempt {
        requested: MachineRelease::Exact(version.clone()),
        attempt: MachineUpgradeAttempt {
            attempt_id: MachineUpgradeAttemptId::random(),
            target: version.clone(),
            outcome: MachineUpgradeOutcome::Succeeded { version },
        },
    };
    write(&data_dir, &stored).unwrap();
    let admission = mutation::MutationGate::new(&run_dir, &data_dir);
    let record = || {
        record_services_down(
            &data_dir,
            &run_dir,
            stored.attempt.clone(),
            "web did not start".to_owned(),
        )
        .unwrap()
    };

    let held = admission.try_installation().unwrap();
    let busy = record();
    assert_eq!(
        busy.outcome,
        MachineUpgradeOutcome::Running {
            stage: MachineUpgradeStage::Readiness
        }
    );
    assert_eq!(read(&data_dir).unwrap(), stored);

    drop(held);
    let recorded = record();
    assert_eq!(
        recorded.outcome,
        MachineUpgradeOutcome::Failed {
            stage: MachineUpgradeStage::Readiness,
            error: "web did not start".to_owned(),
        }
    );
    assert_eq!(read(&data_dir).unwrap().attempt, recorded);
    assert!(admission.try_installation().is_ok());
}

#[test]
fn upgrade_attempt_contract() {
    if let Ok(case) = env::var(CONTRACT_CASE) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(run_contract_case(&case));
        let root = PathBuf::from(env::var_os(CONTRACT_ROOT).unwrap());
        fs::write(root.join("child-completed"), case).unwrap();
        return;
    }

    for case in [
        "retry-active",
        "interrupted",
        "inspection-unknown",
        "launch-failed",
        "cancelled-launch",
        "cancelled-launch-failed",
    ] {
        let root = tempfile::Builder::new()
            .prefix(&format!("ployzd-upgrade-{case}-"))
            .tempdir()
            .unwrap();
        let commands = root.path().join("commands");
        fs::create_dir(&commands).unwrap();
        write_script(
            &commands.join("systemd-run"),
            if case.starts_with("cancelled-launch") {
                "echo started > \"$PLOYZ_UPGRADE_CONTRACT_ROOT/launch-started\"\nwhile [ ! -f \"$PLOYZ_UPGRADE_CONTRACT_ROOT/launch-release\" ]; do /bin/sleep 0.01; done\nprintf '%s\\n' \"$*\" >> \"$PLOYZ_UPGRADE_COMMAND_LOG\"\nif [ \"$PLOYZ_UPGRADE_CONTRACT_CASE\" = cancelled-launch-failed ]; then echo worker launch refused >&2; exit 1; fi"
            } else if case == "launch-failed" {
                "echo worker launch refused >&2; exit 1"
            } else {
                "printf '%s\\n' \"$*\" >> \"$PLOYZ_UPGRADE_COMMAND_LOG\""
            },
        );
        write_script(
            &commands.join("systemctl"),
            match case {
                "interrupted" => "printf 'LoadState=loaded\\nActiveState=inactive\\n'",
                "inspection-unknown" => "echo manager unavailable >&2; exit 1",
                _ => "printf 'LoadState=loaded\\nActiveState=active\\n'",
            },
        );
        let output = std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "installer::upgrade::tests::upgrade_attempt_contract",
                "--nocapture",
            ])
            .env(CONTRACT_CASE, case)
            .env(CONTRACT_ROOT, root.path())
            .env(
                "PLOYZ_UPGRADE_COMMAND_LOG",
                root.path().join("commands.log"),
            )
            .env("PATH", &commands)
            .env("PLOYZ_GITHUB_URL", "https://example.test/staging")
            .env("PLOYZ_CHANNEL_URL", "https://channels.example.test")
            .env_remove("PLOYZ_FALLBACK_URL")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{case}: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(root.path().join("child-completed")).unwrap(),
            case
        );
    }
}

async fn until_launcher(mut done: impl FnMut() -> bool) -> Result<(), tokio::time::error::Elapsed> {
    timeout(Duration::from_secs(5), async {
        while !done() {
            // real-wait: the launcher is a child script whose only signals are files and the lock it holds.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
}

async fn run_contract_case(case: &str) {
    let root = PathBuf::from(env::var_os(CONTRACT_ROOT).unwrap());
    let data = root.join("data");
    let run = root.join("run");
    let admission = mutation::MutationGate::new(&run, &data);
    let attempt_id = MachineUpgradeAttemptId::parse("a".repeat(32)).unwrap();
    let request = RequestMachineUpgradeRequest {
        attempt_id,
        release: MachineRelease::parse("0.5.3").unwrap(),
    };
    let guard = admission.try_installation().unwrap();
    if case.starts_with("cancelled-launch") {
        let launch = tokio::spawn({
            let data = data.clone();
            let run = run.clone();
            let request = request.clone();
            async move {
                super::request(
                    request,
                    super::Downgrade::Refused,
                    super::ReleaseChoice::AnyRelease,
                    data,
                    run,
                    guard,
                )
                .await
            }
        });
        until_launcher(|| root.join("launch-started").exists())
            .await
            .expect("launch did not reach the cancellation window");
        launch.abort();
        assert!(launch.await.unwrap_err().is_cancelled());
        assert!(admission.active().unwrap());
        assert!(matches!(
            admission.try_installation(),
            Err(mutation::Error::Busy)
        ));
        fs::write(root.join("launch-release"), "continue").unwrap();
        until_launcher(|| admission.try_installation().is_ok())
            .await
            .expect("detached launch did not finish");
        let observed = replay(&request, &data, &run).await.unwrap().unwrap();
        if case == "cancelled-launch-failed" {
            assert!(matches!(
                observed.outcome,
                MachineUpgradeOutcome::Failed {
                    stage: MachineUpgradeStage::Launching,
                    ..
                }
            ));
            assert!(!admission.active().unwrap());
            assert!(admission.try_mutation().is_ok());
        } else {
            assert!(matches!(observed.outcome, MachineUpgradeOutcome::Accepted));
            assert!(admission.active().unwrap());
        }
        assert_eq!(
            fs::read_to_string(root.join("commands.log"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        return;
    }
    let accepted = super::request(
        request.clone(),
        super::Downgrade::Refused,
        super::ReleaseChoice::AnyRelease,
        data.clone(),
        run.clone(),
        guard,
    )
    .await
    .unwrap();

    match case {
        "retry-active" => {
            assert!(matches!(accepted.outcome, MachineUpgradeOutcome::Accepted));
            assert_eq!(
                replay(&request, &data, &run).await.unwrap(),
                Some(accepted.clone())
            );
            assert!(matches!(
                admission.try_mutation(),
                Err(mutation::Error::Busy)
            ));
            let conflict = RequestMachineUpgradeRequest {
                attempt_id,
                release: MachineRelease::parse("0.5.4").unwrap(),
            };
            assert!(matches!(
                replay(&conflict, &data, &run).await,
                Err(Error::AttemptConflict(id)) if id == attempt_id
            ));

            let guard = admission.try_installation().unwrap();
            assert_eq!(
                super::request(
                    request,
                    super::Downgrade::Refused,
                    super::ReleaseChoice::AnyRelease,
                    data.clone(),
                    run.clone(),
                    guard
                )
                .await
                .unwrap(),
                accepted
            );
            let guard = admission.try_installation().unwrap();
            let other = RequestMachineUpgradeRequest {
                attempt_id: MachineUpgradeAttemptId::parse("b".repeat(32)).unwrap(),
                release: MachineRelease::parse("0.5.3").unwrap(),
            };
            assert!(matches!(
                super::request(
                    other,
                    super::Downgrade::Refused,
                    super::ReleaseChoice::AnyRelease,
                    data.clone(),
                    run.clone(),
                    guard
                )
                .await,
                Err(Error::Busy)
            ));
            let log = fs::read_to_string(root.join("commands.log")).unwrap();
            assert_eq!(log.lines().count(), 1, "{log}");
            for required in [
                "--property=Type=exec",
                "--property=RuntimeMaxSec=15min",
                "--property=NoNewPrivileges=yes",
                "--property=ProtectSystem=full",
                "upgrade-worker",
                "--attempt",
                attempt_id.as_str(),
                // The worker downloads the release, so it reads the daemon's mirror overrides.
                "--setenv=PLOYZ_GITHUB_URL=https://example.test/staging",
                // A channel upgrade resolves its version there too.
                "--setenv=PLOYZ_CHANNEL_URL=https://channels.example.test",
            ] {
                assert!(log.contains(required), "missing {required}: {log}");
            }
            assert!(!log.contains("PLOYZ_FALLBACK_URL"), "{log}");
        }
        "interrupted" => {
            assert!(matches!(
                read(&data).unwrap().attempt.outcome,
                MachineUpgradeOutcome::Accepted
            ));
            let foreign = RequestMachineUpgradeRequest {
                attempt_id: MachineUpgradeAttemptId::random(),
                release: MachineRelease::parse("2.0.0").unwrap(),
            };
            assert!(matches!(
                replay(&foreign, &data, &run).await,
                Err(Error::Resolve(InstallError::ReleaseSelection(_)))
            ));
            assert!(admission.active().unwrap());
            let observed = replay(&request, &data, &run).await.unwrap().unwrap();
            assert_eq!(read(&data).unwrap().attempt, observed);
            assert_eq!(latest(&data, &run).await.unwrap(), Some(observed.clone()));
            assert!(matches!(
                observed.outcome,
                MachineUpgradeOutcome::Interrupted {
                    stage: MachineUpgradeStage::Launching,
                }
            ));
            assert!(!admission.active().unwrap());
            assert!(admission.try_mutation().is_ok());
        }
        "inspection-unknown" => {
            assert!(matches!(
                replay(&request, &data, &run).await,
                Err(Error::WorkerEvidence(ref message))
                    if message.contains("manager unavailable")
            ));
            assert!(admission.active().unwrap());
            assert!(matches!(
                admission.try_mutation(),
                Err(mutation::Error::Busy)
            ));
        }
        "launch-failed" => {
            assert!(matches!(
                accepted.outcome,
                MachineUpgradeOutcome::Failed {
                    stage: MachineUpgradeStage::Launching,
                    ref error,
                } if error == "launch Machine upgrade worker: worker launch refused"
            ));
            assert!(!admission.active().unwrap());
            assert_eq!(replay(&request, &data, &run).await.unwrap(), Some(accepted));
        }
        other => panic!("unknown upgrade contract case {other}"),
    }
}

/// The worker upgrades an installed daemon to a local release of 0.5.3; markers tell the fake
/// systemd which release misbehaves.
#[tokio::test]
async fn upgrade_worker_contract() {
    if let Ok(case) = env::var(WORKER_CASE) {
        let root = PathBuf::from(env::var_os("PLOYZ_INSTALLER_CONTRACT_ROOT").unwrap());
        run_worker_case(&root, &case).await;
        fs::write(root.join("child-completed"), case).unwrap();
        return;
    }

    for case in [
        "incompatible",
        "succeeded",
        "readiness-restored",
        "soak-restored",
        "activation-restored",
        "restore-failed",
        "before-activation",
        "already-installed",
        "other-line",
        "foreign-target",
        "downgrade-before-fence",
        "downgrade-fence-aware",
    ] {
        let fixture = fixture(case);
        let root = fixture.path();
        let release = if case == "before-activation" {
            "corrupt"
        } else {
            "success"
        };
        create_installation_fixture(root, release);
        write_script(&root.join("commands/systemctl"), SYSTEMCTL);
        run_contract_child_with_environment(
            "installer::upgrade::tests::upgrade_worker_contract",
            root,
            WORKER_CASE.into(),
            case.into(),
            case,
            [],
        );
    }
}

async fn run_worker_case(root: &Path, case: &str) {
    let paths = InstallPaths::at(root);
    let mark = |marker: &str| fs::write(root.join(marker), "").unwrap();
    write_existing_daemon(
        &paths,
        match case {
            "other-line" => "0.9.9",
            "downgrade-before-fence" | "downgrade-fence-aware" => "0.5.4",
            _ => "0.5.2",
        },
    );
    match case {
        "readiness-restored" => {
            mark("broken-0.5.3");
            mark("active-ployz-volume-plugin.socket");
            mark("active-ployz-volume-plugin.service");
        }
        "activation-restored" => fs::write(&paths.systemd_dir, "blocked").unwrap(),
        "downgrade-before-fence" | "downgrade-fence-aware" => {
            if case == "downgrade-fence-aware" {
                mark("fence-aware-0.5.3");
            }
            write_script(&root.join("commands/iptables"), RESET_FENCE_IPTABLES);
        }
        "soak-restored" => mark("crashing-0.5.3"),
        "restore-failed" => {
            mark("broken-0.5.3");
            mark("broken-0.5.2");
        }
        "already-installed" => {
            // An earlier Upgrade retained 0.5.2; this one replaces nothing.
            fs::rename(paths.daemon(), paths.bin_dir.join("ployzd.previous")).unwrap();
            write_existing_daemon(&paths, "0.5.3");
            mark("broken-0.5.3");
        }
        _ => {}
    }
    // 0.5.2 wrote ployz.service and ployz.socket, and the plugin units only where it had them.
    let seeded: &[&str] = match case {
        "readiness-restored" => &[
            "ployz.service",
            "ployz.socket",
            "ployz-volume-plugin.socket",
            "ployz-volume-plugin.service",
        ],
        "soak-restored" | "restore-failed" | "other-line" => &["ployz.service", "ployz.socket"],
        _ => &[],
    };
    if !seeded.is_empty() {
        fs::create_dir_all(&paths.systemd_dir).unwrap();
    }
    for unit in seeded {
        fs::write(paths.systemd_dir.join(unit), format!("0.5.2 {unit}\n")).unwrap();
    }
    drop(crate::machine::LocalMachineStore::open(paths.layout.data_dir()).unwrap());
    let units_before = unit_files(&paths);
    let before = fs::read(paths.daemon()).unwrap();
    let attempt_id = MachineUpgradeAttemptId::parse("a".repeat(32)).unwrap();
    let target = MachineVersion::parse(if case == "foreign-target" {
        "0.4.0"
    } else {
        "0.5.3"
    })
    .unwrap();
    write(
        paths.layout.data_dir(),
        &StoredAttempt {
            requested: MachineRelease::Exact(target.clone()),
            attempt: MachineUpgradeAttempt {
                attempt_id,
                target: target.clone(),
                outcome: MachineUpgradeOutcome::Accepted,
            },
        },
    )
    .unwrap();
    mutation::MutationGate::new(paths.layout.run_dir(), paths.layout.data_dir())
        .mark_active(attempt_id.as_str())
        .unwrap();
    fs::create_dir_all(paths.layout.run_dir()).unwrap();
    if matches!(case, "incompatible" | "other-line" | "foreign-target") {
        let data = paths.layout.data_dir();
        let file = data.join("machine.json");
        if case == "incompatible" {
            let old = fs::read_to_string(&file)
                .unwrap()
                .replacen("body_v1", "body", 1);
            fs::write(&file, old).unwrap();
        }
        let record = fs::read(&file).unwrap();
        let source = ReleaseSource::Local(root.join("release"));
        let request = super::super::InstallRequest {
            release: MachineRelease::Exact(target),
            mode: super::super::InstallMode::InstallationOnly,
        };
        let receipt = fs::read(data.join(RECEIPT_FILE)).unwrap();
        // `ployzd install` replaces an earlier line's daemon over this line's record
        // (installer::tests); an Upgrade never does.
        let install = if case == "other-line" {
            None
        } else {
            Some(super::super::install_at(&source, request, paths.clone()).await)
        };
        let worker = work(&source, &paths, attempt_id).await;
        if case == "incompatible" {
            assert!(matches!(install, Some(Err(InstallError::MachineState(_)))));
            assert!(matches!(worker, Err(Error::MachineState(_))));
            assert!(matches!(
                super::super::prepare::prepare_at(&paths, true, async || Ok(())).await,
                Err(InstallError::MachineState(_))
            ));
        } else {
            assert!(matches!(
                install,
                None | Some(Err(InstallError::ReleaseSelection(_)))
            ));
            assert!(matches!(
                worker,
                Err(Error::Resolve(InstallError::ReleaseSelection(_)))
            ));
        }
        assert!(!paths.layout.prepare_dir().exists());
        assert_eq!(fs::read(data.join(RECEIPT_FILE)).unwrap(), receipt);
        assert_eq!(
            fs::read_to_string(data.join(".upgrade-active")).unwrap(),
            attempt_id.as_str()
        );
        assert_eq!(fs::read(file).unwrap(), record);
        assert_eq!(fs::read(paths.daemon()).unwrap(), before);
        assert_eq!(unit_files(&paths), units_before);
        assert!(!root.join("systemctl.log").exists());
        if case == "foreign-target" {
            write_script(
                &root.join("commands/systemctl"),
                "printf 'LoadState=loaded\\nActiveState=inactive\\n'",
            );
            reconcile(data, paths.layout.run_dir()).await.unwrap();
            assert!(matches!(
                read(data).unwrap().attempt.outcome,
                MachineUpgradeOutcome::Interrupted {
                    stage: MachineUpgradeStage::Launching
                }
            ));
            assert!(!data.join(".upgrade-active").exists());
        }
        return;
    }
    let api = UnixListener::bind(paths.layout.socket()).unwrap();
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(FakeMachineApi(root.join("running-version")))
            .serve_with_incoming(UnixListenerStream::new(api)),
    );

    let result = work(
        &ReleaseSource::Local(root.join("release")),
        &paths,
        attempt_id,
    )
    .await;

    let outcome = read(paths.layout.data_dir()).unwrap().attempt.outcome;
    match (&result, &outcome) {
        (Ok(()), MachineUpgradeOutcome::Succeeded { .. }) => {}
        (Err(Error::Upgrade(returned)), MachineUpgradeOutcome::Failed { error, .. }) => {
            assert_eq!(&returned.to_string(), error);
        }
        unexpected => panic!("{case}: worker returned and recorded {unexpected:?}"),
    }
    let installed = fs::read(paths.daemon()).unwrap();
    let upgraded = fs::read(root.join("payload/ployzd")).unwrap();
    let unready = "check daemon readiness: exited with exit status: 3";
    let failed = |error: &str| MachineUpgradeOutcome::Failed {
        stage: MachineUpgradeStage::Readiness,
        error: error.into(),
    };
    let started = [
        "restart ployz.socket ployz.service",
        "try-restart ployz-volume-plugin.service",
    ];
    let restored = [
        "restart ployz.socket ployz.service",
        "try-restart ployz-volume-plugin.service",
        "reset-failed ployz.socket ployz.service",
        "restart ployz.socket ployz.service",
    ];
    match case {
        "succeeded" => {
            assert_eq!(
                outcome,
                MachineUpgradeOutcome::Succeeded { version: target }
            );
            assert_eq!(installed, upgraded);
            assert_eq!(transitions(root), started);
        }
        "readiness-restored" => {
            assert_eq!(outcome, failed(&format!("{unready}; restored 0.5.2")));
            assert_eq!(installed, before);
            assert_eq!(unit_files(&paths), units_before);
            assert_eq!(reloads(root), 2, "the release's activation and the restore");
            // The restored release's uninstall stays: it removes a superset of the units.
            assert_eq!(
                fs::read(paths.bin_dir.join("ployz-uninstall")).unwrap(),
                fs::read(root.join("payload/ployz-uninstall")).unwrap()
            );
            // The plugin units were running before the Upgrade, so they come back even if the
            // bad release stopped them.
            assert_eq!(
                transitions(root),
                [
                    "restart ployz.socket ployz.service",
                    "try-restart ployz-volume-plugin.service",
                    "reset-failed ployz.socket ployz.service",
                    "reset-failed ployz-volume-plugin.socket",
                    "reset-failed ployz-volume-plugin.service",
                    "restart ployz.socket ployz.service",
                    "restart ployz-volume-plugin.socket",
                    "restart ployz-volume-plugin.service",
                ]
            );
        }
        "soak-restored" => {
            assert!(matches!(
                outcome,
                MachineUpgradeOutcome::Failed {
                    stage: MachineUpgradeStage::Readiness,
                    ref error,
                } if error.starts_with("soak daemon: ployz.service restarted (main PID ")
                    && error.ends_with("; restored 0.5.2")
            ));
            assert_eq!(installed, before);
            assert_eq!(transitions(root), restored);
            let units = unit_files(&paths);
            assert_eq!(units, units_before, "a unit the release added goes again");
            assert_eq!(units.iter().filter(|(_, text)| text.is_some()).count(), 2);
        }
        "activation-restored" => {
            assert!(matches!(
                outcome,
                MachineUpgradeOutcome::Failed {
                    stage: MachineUpgradeStage::Activating,
                    ref error,
                } if error.starts_with("create systemd unit directory:")
                    && error.ends_with("; restored 0.5.2")
            ));
            assert_eq!(installed, before);
            assert_eq!(
                transitions(root),
                [
                    "reset-failed ployz.socket ployz.service",
                    "restart ployz.socket ployz.service",
                ]
            );
            assert_eq!(reloads(root), 0, "no unit changed, so nothing to reload");
        }
        "restore-failed" => {
            assert_eq!(
                outcome,
                failed(&format!("{unready}; restore failed: {unready}"))
            );
        }
        "before-activation" => {
            assert!(matches!(
                outcome,
                MachineUpgradeOutcome::Failed {
                    stage: MachineUpgradeStage::Verifying,
                    ref error,
                } if error.starts_with("artifact verification: ") && !error.contains("restore")
            ));
            assert_eq!(installed, before);
            assert!(transitions(root).is_empty());
        }
        "already-installed" => {
            assert_eq!(outcome, failed(unready));
            assert_eq!(installed, before);
            assert_eq!(transitions(root), started);
        }
        "downgrade-before-fence" => {
            assert_eq!(
                outcome,
                MachineUpgradeOutcome::Succeeded { version: target }
            );
            assert!(
                root.join("unhooked").exists(),
                "the reset fence's hook stayed"
            );
            assert!(root.join("unchained").exists(), "PLOYZ-RETIRED stayed");
        }
        "downgrade-fence-aware" => {
            assert_eq!(
                outcome,
                MachineUpgradeOutcome::Succeeded { version: target }
            );
            assert!(!root.join("unhooked").exists());
            assert!(!root.join("unchained").exists());
        }
        other => panic!("unknown upgrade worker case {other}"),
    }
    assert!(
        !mutation::MutationGate::new(paths.layout.run_dir(), paths.layout.data_dir())
            .active()
            .unwrap()
    );
}

/// The four unit files `install-units` writes, `None` where one is absent.
fn unit_files(paths: &InstallPaths) -> Vec<(String, Option<String>)> {
    [
        "ployz.service",
        "ployz.socket",
        "ployz-volume-plugin.socket",
        "ployz-volume-plugin.service",
    ]
    .map(|name| {
        let text = fs::read_to_string(paths.systemd_dir.join(name)).ok();
        (name.to_owned(), text)
    })
    .into()
}

fn reloads(root: &Path) -> usize {
    fs::read_to_string(root.join("systemctl.log"))
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == "daemon-reload")
        .count()
}

/// The systemd commands that start, stop, or reset units, in order.
fn transitions(root: &Path) -> Vec<String> {
    fs::read_to_string(root.join("systemctl.log"))
        .unwrap_or_default()
        .lines()
        .filter(|line| {
            matches!(
                line.split_whitespace().next(),
                Some("restart" | "try-restart" | "reset-failed")
            )
        })
        .map(str::to_owned)
        .collect()
}

/// A Machine API that answers every call as `DescribeContract` for the daemon the fake
/// systemd last started.
#[derive(Clone)]
struct FakeMachineApi(PathBuf);

impl tonic::server::NamedService for FakeMachineApi {
    const NAME: &'static str = "ployz.rpc.v2.MachineRpc";
}

impl tonic::codegen::Service<http::Request<tonic::body::Body>> for FakeMachineApi {
    type Response = http::Response<tonic::body::Body>;
    type Error = Infallible;
    type Future = tonic::codegen::BoxFuture<Self::Response, Infallible>;

    fn poll_ready(&mut self, _context: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: http::Request<tonic::body::Body>) -> Self::Future {
        let running = fs::read_to_string(&self.0).unwrap_or_default();
        let running = running.trim().to_owned();
        let fence_aware = self
            .0
            .with_file_name(format!("fence-aware-{running}"))
            .exists();
        Box::pin(async move {
            Ok(
                tonic::server::Grpc::new(tonic::codec::ProstCodec::default())
                    .unary(
                        Contract {
                            version: running,
                            fence_aware,
                        },
                        request,
                    )
                    .await,
            )
        })
    }
}

struct Contract {
    version: String,
    fence_aware: bool,
}

impl tonic::server::UnaryService<OpaquePayload> for Contract {
    type Response = OpaquePayload;
    type Future = std::future::Ready<Result<tonic::Response<OpaquePayload>, tonic::Status>>;

    fn call(&mut self, _request: tonic::Request<OpaquePayload>) -> Self::Future {
        std::future::ready(Ok(tonic::Response::new(
            RpcResponse::from(ContractDescription {
                machine_id: MachineId::random(),
                protocol_major: PROTOCOL_MAJOR,
                daemon_version: self.version.clone(),
                capabilities: self
                    .fence_aware
                    .then(|| CapabilityName::parse(ployz_core::RETIRED_FENCE_CAPABILITY).unwrap())
                    .into_iter()
                    .collect(),
                sealing: None,
                attest: None,
            })
            .encode()
            .unwrap(),
        )))
    }
}

#[test]
fn only_a_direct_connection_downgrades() {
    let installed = MachineVersion::parse("0.5.3").unwrap();
    let older = MachineVersion::parse("0.5.2").unwrap();
    let newer = MachineVersion::parse("0.5.4").unwrap();

    let refused = super::Downgrade::Refused.admit(Some(&installed), &older);
    assert!(
        matches!(&refused, Err(Error::Downgrade { installed: i, target: t }) if *i == installed && *t == older),
        "Ployz Cloud downgraded the Machine: {refused:?}"
    );
    assert!(
        super::Downgrade::Allowed
            .admit(Some(&installed), &older)
            .is_ok()
    );
    for (policy, target) in [
        (super::Downgrade::Refused, &installed),
        (super::Downgrade::Refused, &newer),
    ] {
        assert!(policy.admit(Some(&installed), target).is_ok());
    }
    assert!(super::Downgrade::Refused.admit(None, &older).is_ok());
}

#[tokio::test]
async fn an_operator_names_only_a_release_a_channel_resolves_to() {
    let version =
        |patch: &str| MachineVersion::parse(super::super::release::on_this_line(patch)).unwrap();
    let root = tempfile::tempdir().unwrap();
    let line = root.path().join(version("0").line());
    fs::create_dir_all(&line).unwrap();
    fs::write(line.join("stable"), format!("v{}\n", version("16"))).unwrap();
    fs::write(line.join("beta"), format!("v{}\n", version("17-beta.2"))).unwrap();
    let source = ReleaseSource::Local(root.path().to_owned());
    let installed = version("15");
    let admit = async |choice: ReleaseChoice, requested: &MachineRelease, target: &str| {
        choice
            .admit(requested, &version(target), &source, Some(&installed))
            .await
    };
    let exact = |rest: &str| MachineRelease::Exact(version(rest));

    for (requested, target) in [
        (MachineRelease::Stable, "16"),
        (MachineRelease::Beta, "17-beta.2"),
        (exact("16"), "16"),
        (exact("17-beta.2"), "17-beta.2"),
    ] {
        assert!(
            admit(ReleaseChoice::ChannelResolved, &requested, target)
                .await
                .is_ok(),
            "an Operator was refused {requested}"
        );
    }
    for off_channel in ["17-beta.1", "15", "14"] {
        let refused = admit(
            ReleaseChoice::ChannelResolved,
            &exact(off_channel),
            off_channel,
        )
        .await;
        assert!(
            matches!(&refused, Err(Error::OffChannel { target }) if *target == version(off_channel)),
            "an Operator chose {off_channel}: {refused:?}"
        );
        assert!(
            admit(ReleaseChoice::AnyRelease, &exact(off_channel), off_channel)
                .await
                .is_ok()
        );
    }
}

#[tokio::test]
async fn a_channel_that_fails_to_resolve_does_not_hide_the_other() {
    let version =
        |patch: &str| MachineVersion::parse(super::super::release::on_this_line(patch)).unwrap();
    let root = tempfile::tempdir().unwrap();
    let line = root.path().join(version("0").line());
    fs::create_dir_all(&line).unwrap();
    fs::write(line.join("beta"), format!("v{}\n", version("17-beta.2"))).unwrap();
    let source = ReleaseSource::Local(root.path().to_owned());
    let installed = version("15");
    let admit = async |target: &str| {
        ReleaseChoice::ChannelResolved
            .admit(
                &MachineRelease::Exact(version(target)),
                &version(target),
                &source,
                Some(&installed),
            )
            .await
    };

    assert!(
        admit("17-beta.2").await.is_ok(),
        "beta's release was refused while stable could not resolve"
    );
    let refused = admit("14").await;
    assert!(
        matches!(&refused, Err(Error::OffChannel { .. })),
        "an unresolvable channel did not refuse by capability: {refused:?}"
    );
}

#[tokio::test]
async fn worker_executable_falls_back_only_to_a_daemon_on_this_line() {
    let root = fixture("worker-executable");
    let paths = InstallPaths::at(root.path());
    let installed = paths.daemon();
    let deleted = root.path().join("ployzd (deleted)");

    write_existing_daemon(&paths, &super::super::release::on_this_line("7"));
    assert_eq!(
        resolve_worker_executable(deleted.clone(), &paths)
            .await
            .unwrap(),
        installed
    );

    let live = root.path().join("live-ployzd");
    fs::write(&live, b"live").unwrap();
    assert_eq!(
        resolve_worker_executable(live.clone(), &paths)
            .await
            .unwrap(),
        live
    );

    write_existing_daemon(&paths, "0.4.5");
    let refused = resolve_worker_executable(deleted.clone(), &paths).await;
    assert!(
        matches!(&refused, Err(Error::Launch(detail)) if detail.contains("another release line")),
        "a daemon from another line ran the upgrade: {refused:?}"
    );

    write_existing_daemon(&paths, "garbage");
    assert!(
        resolve_worker_executable(deleted.clone(), &paths)
            .await
            .is_err(),
        "a daemon reporting no version ran the upgrade"
    );

    fs::remove_file(&installed).unwrap();
    assert_eq!(
        resolve_worker_executable(deleted.clone(), &paths)
            .await
            .unwrap(),
        deleted
    );
}
