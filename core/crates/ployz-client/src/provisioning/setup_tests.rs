//! Setup scenarios that run the shared installer path with a locally built bootstrap.

use ployz_core::error_chain;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use ployz_core::ReleaseSignatureError;
use sha2::{Digest, Sha256};

use super::*;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Writes a script from a child process: a write descriptor held here while another test forks
/// would make exec fail with ETXTBSY.
pub(super) fn write_executable(path: &Path, body: impl AsRef<[u8]>) {
    use std::io::Write;
    let mut writer = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    writer
        .stdin
        .take()
        .unwrap()
        .write_all(body.as_ref())
        .unwrap();
    assert!(writer.wait().unwrap().success());
}

fn daemon_archive() -> &'static str {
    bootstrap::daemon_archive(env::consts::ARCH).unwrap()
}

/// A release directory whose fake daemon logs installer arguments and exits with `status`.
fn release_fixture(root: &Path, log: &Path, status: u8) -> PathBuf {
    let release = root.join("release");
    let payload = root.join("payload");
    fs::create_dir(&release).unwrap();
    fs::create_dir(&payload).unwrap();
    write_executable(
        &payload.join("ployzd"),
        format!(
            "#!/bin/sh\nif [ \"${{1:-}}\" = version ]; then printf '%s\\n' '{VERSION}'; else printf '%s%s\\n' \"$*\" \"${{PLOYZ_RELEASE_DIR:+ release-dir=$PLOYZ_RELEASE_DIR}}\" >> '{}'; exit {status}; fi\n",
            log.display()
        ),
    );
    let archive = release.join(daemon_archive());
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&payload)
            .arg("ployzd")
            .status()
            .unwrap()
            .success()
    );
    let hash = hex::encode(Sha256::digest(fs::read(&archive).unwrap()));
    let checksums = format!("{hash}  {}\n", daemon_archive());
    let version = ployz_core::MachineVersion::parse(VERSION).unwrap();
    fs::write(release.join("checksums.txt"), &checksums).unwrap();
    fs::write(
        release.join(ployz_core::RELEASE_SIGNATURE_ASSET),
        ployz_testkit::release_key::sign_release(checksums.as_bytes(), &version),
    )
    .unwrap();
    release
}

async fn bootstrap(release: &Path) -> Result<Bootstrap, ProvisionError> {
    Release::from_release_dir(release, env::consts::ARCH)?
        .download()
        .await
}

/// A remote whose `ssh` runs `ssh_script` and whose `scp` logs and succeeds.
fn remote(root: &Path, destination: &str, log: &Path, ssh_script: &str) -> Remote {
    let target = RemoteTarget::new(
        Some(destination.to_owned()),
        Some(String::new()),
        std::time::Duration::from_secs(20),
        HostKeys {
            prompts: false,
            accept_new: false,
            accept: format!("ployz server add {destination} --accept-new-host-key"),
        },
    );
    let mut remote = Remote::from_target(&target).unwrap();
    let ssh = root.join("ssh");
    let scp = root.join("scp");
    write_executable(&ssh, ssh_script);
    write_executable(
        &scp,
        format!(
            "#!/bin/sh\nprintf 'scp %s\\n' \"$*\" >> '{}'\n",
            log.display()
        ),
    );
    remote.ssh = ssh;
    remote.scp = scp;
    remote.control_path = Some(root.join("control-%C"));
    remote
}

#[tokio::test]
async fn bootstrap_can_repair_a_missing_daemon_but_cannot_cross_lines() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    for (script, expected) in [
        ("exit 127", Some(false)),
        ("echo 0.4.0", None),
        ("echo 0.5.0-beta.0", Some(false)),
        ("echo 1.2.3", None),
        (concat!("echo ", env!("CARGO_PKG_VERSION")), Some(true)),
    ] {
        let host = remote(
            root,
            "root@example.com",
            &root.join("log"),
            &format!("#!/bin/sh\n{script}\n"),
        );
        let result = host.installed_is_current().await;
        match expected {
            Some(current) => assert_eq!(result.unwrap(), current),
            None => assert!(matches!(result, Err(ProvisionError::IncompatibleDaemon(_)))),
        }
    }
}

fn probe_document(docker: &str) -> String {
    format!(
        r#"{{"facts": {{"os": {{"id": "debian", "name": "Debian", "version_id": "13"}},
"kernel": "6.12.0", "arch": "x86_64", "virt": {{"Vm": {{"kind": "kvm"}}}},
"secure_boot": false, "cgroup": "V2", "systemd": true, "cpu_count": 2,
"memory_total_bytes": 4294967296, "disks": [], "docker": {docker}, "zpool_present": false}},
"assessment": {{"blockers": [], "warnings": [], "zfs": {{"Ineligible": {{"reason": {{"code": "root_reserve", "message": "full"}}}}}}}}}}"#
    )
}

fn probe_arm(root: &Path, document: &str) -> String {
    let path = root.join("probe.json");
    fs::write(&path, document).unwrap();
    format!("  *\"'--probe' '--json'\"*) cat '{}' ;;", path.display())
}

fn consent() -> DockerConsent {
    DockerConsent {
        given: false,
        rerun: "ployz server add root@host --replace-docker".into(),
    }
}
async fn run_remote(remote: &Remote, release: &Path) -> Result<(), ProvisionError> {
    let host = remote.preflight().await?;
    let release = Release::from_release_dir(release, &host.architecture)?;
    remote
        .install_release(
            &host,
            &release,
            VERSION,
            &StoragePreparation::None,
            &consent(),
        )
        .await
}

#[tokio::test]
async fn a_failed_local_install_reports_the_last_line_the_installer_wrote() {
    let fixture = tempfile::tempdir().unwrap();
    let daemon = fixture.path().join("ployzd");
    write_executable(
        &daemon,
        "#!/bin/sh\necho 'checking disk' >&2\necho 'prepare ZFS storage: Host root is full' >&2\necho >&2\nexit 1\n",
    );

    let error = run_installer(&daemon, None, VERSION, Preparation::SoftwareOnly)
        .await
        .unwrap_err();

    assert_eq!(error.to_string(), "prepare ZFS storage: Host root is full");
}

#[tokio::test]
async fn local_setup_runs_the_verified_bootstrap_installer() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let release = release_fixture(fixture.path(), &log, 17);

    let error = install_local(
        &bootstrap(&release).await.unwrap(),
        VERSION,
        Preparation::Host {
            storage: &StoragePreparation::None,
            group_user: None,
            replace_docker: false,
        },
    )
    .await
    .unwrap_err();

    assert!(
        matches!(error, ProvisionError::InstallFailed { .. }),
        "{error}"
    );
    let log = fs::read_to_string(log).unwrap();
    let release_dir = log
        .trim()
        .strip_prefix(&format!(
            "install --version {VERSION} --storage none release-dir="
        ))
        .expect(&log);
    assert!(!Path::new(release_dir).exists(), "{log}");
}

#[tokio::test]
async fn corrupt_local_bootstrap_is_rejected_before_execution() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let release = release_fixture(fixture.path(), &log, 0);
    fs::write(release.join(daemon_archive()), b"corrupt").unwrap();

    let Err(error) = bootstrap(&release).await else {
        panic!("corrupt bootstrap was accepted");
    };

    assert!(
        error.to_string().contains("bootstrap verification"),
        "{error}"
    );
    assert!(!log.exists(), "corrupt bootstrap executed");
}

#[tokio::test]
async fn bootstrap_with_rewritten_checksums_is_rejected_before_execution() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let release = release_fixture(fixture.path(), &log, 0);
    fs::write(release.join(daemon_archive()), b"swapped").unwrap();
    let hash = hex::encode(Sha256::digest(b"swapped"));
    fs::write(
        release.join("checksums.txt"),
        format!("{hash}  {}\n", daemon_archive()),
    )
    .unwrap();

    let Err(error) = bootstrap(&release).await else {
        panic!("a bootstrap with rewritten checksums was accepted");
    };

    assert!(
        matches!(
            error,
            ProvisionError::BootstrapSignature(ReleaseSignatureError::Invalid(_))
        ),
        "{error:?}"
    );
    assert!(!log.exists(), "unsigned bootstrap executed");
}

#[tokio::test]
async fn unsigned_bootstrap_is_rejected_before_execution() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let release = release_fixture(fixture.path(), &log, 0);
    fs::remove_file(release.join(ployz_core::RELEASE_SIGNATURE_ASSET)).unwrap();

    let Err(error) = bootstrap(&release).await else {
        panic!("an unsigned bootstrap was accepted");
    };

    assert_eq!(
        error.to_string(),
        format!("Release {VERSION} is not signed, and Ployz installs only signed releases.")
    );
    assert!(!log.exists(), "unsigned bootstrap executed");
}

/// A fake ssh that runs the stage and fetch commands here for real, as the host would.
fn fetching_host(log: &Path) -> String {
    let probe = probe_arm(log.parent().unwrap(), &probe_document(r#""Absent""#));
    format!(
        r#"#!/bin/sh
printf 'ssh %s\n' "$*" >> '{log}'
for last; do :; done
case "$*" in
  *' whoami') echo root ;;
  *'uname -s; uname -m') printf 'Linux\n{arch}\n' ;;
  *'mkdir -m 700 -- '*|*'curl '*) exec sh -c "$last" ;;
  *'chmod 700 '*' version') printf '%s\n' '{VERSION}' ;;
{probe}
  *" 'install' "*) ;;
  *'rm -rf -- '*) ;;
  *' -O exit '*) ;;
  *) echo "unexpected ssh invocation: $*" >&2; exit 24 ;;
esac
"#,
        log = log.display(),
        arch = env::consts::ARCH,
    )
}

/// Check that `stage` holds a release the installer can install from without downloading:
/// signed checksums and the archive they vouch for.
fn assert_staged_release(stage: &Path) {
    let release = Release::from_release_dir(stage, env::consts::ARCH).unwrap();
    let archive = fs::read(stage.join(daemon_archive())).unwrap();
    assert_eq!(hex::encode(Sha256::digest(archive)), release.sha256());
}

/// The stage directory the setup made, from its log.
fn stage_directory(log: &str) -> PathBuf {
    let start = log.find("/tmp/ployz-bootstrap-").expect(log);
    PathBuf::from(
        log[start..]
            .split(|c: char| c == '\'' || c.is_whitespace())
            .next()
            .unwrap(),
    )
}

#[tokio::test]
async fn the_host_downloads_the_release_itself_and_nothing_is_sent() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let release = release_fixture(fixture.path(), &fixture.path().join("installer.log"), 0);
    let remote = remote(fixture.path(), "root@host", &log, &fetching_host(&log));

    run_remote(&remote, &release).await.unwrap();

    let log = fs::read_to_string(&log).unwrap();
    assert!(!log.contains("scp "), "{log}");
    let stage = stage_directory(&log);
    let staged = stage.join("ployzd").exists();
    let release = std::panic::catch_unwind(|| assert_staged_release(&stage));
    fs::remove_dir_all(&stage).unwrap();
    assert!(staged, "{log}");
    assert!(release.is_ok(), "{log}");
    assert!(
        log.contains(&format!("env 'PLOYZ_RELEASE_DIR={}' ", stage.display())),
        "{log}"
    );
}

/// The stage holds only this CLI's release, so a channel or another version is downloaded by
/// the installer, as before.
#[tokio::test]
async fn another_version_is_installed_from_the_mirrors_not_the_stage() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let release = release_fixture(fixture.path(), &fixture.path().join("installer.log"), 0);
    let remote = remote(fixture.path(), "root@host", &log, &fetching_host(&log));
    let host = remote.preflight().await.unwrap();
    let verified = Release::from_release_dir(&release, &host.architecture).unwrap();

    remote
        .install_release(
            &host,
            &verified,
            "stable",
            &StoragePreparation::None,
            &consent(),
        )
        .await
        .unwrap();

    let log = fs::read_to_string(&log).unwrap();
    let stage = stage_directory(&log);
    fs::remove_dir_all(&stage).unwrap();
    assert!(
        log.contains("'install' '--version' 'stable' '--storage' 'none'\n"),
        "{log}"
    );
    assert!(!log.contains("PLOYZ_RELEASE_DIR"), "{log}");
}

/// The host runs only an archive whose sha256 is the one the signed checksums give.
#[tokio::test]
async fn an_archive_that_does_not_match_the_signed_checksum_never_runs_on_the_host() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let release = release_fixture(fixture.path(), &fixture.path().join("installer.log"), 0);
    let remote = remote(fixture.path(), "root@host", &log, &fetching_host(&log));
    let host = remote.preflight().await.unwrap();
    let verified = Release::from_release_dir(&release, &host.architecture).unwrap();
    fs::write(release.join(daemon_archive()), b"swapped").unwrap();

    let error = remote
        .install_release(
            &host,
            &verified,
            VERSION,
            &StoragePreparation::None,
            &consent(),
        )
        .await
        .unwrap_err();

    assert!(
        matches!(error, ProvisionError::BootstrapVerification(_)),
        "{error:?}"
    );
    let log = fs::read_to_string(&log).unwrap();
    let stage = stage_directory(&log);
    let staged = stage.join("ployzd").exists();
    fs::remove_dir_all(&stage).unwrap();
    assert!(!staged, "{log}");
    assert!(!log.contains("'install' '--version'"), "{log}");
}

#[tokio::test]
async fn ssh_setup_transfers_one_bootstrap_when_the_host_cannot_download_it() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let release = release_fixture(fixture.path(), &fixture.path().join("installer.log"), 0);
    let remote = remote(
        fixture.path(),
        "deploy@2001:db8::1",
        &log,
        &format!(
            r#"#!/bin/sh
printf 'ssh %s\n' "$*" >> '{log}'
case "$*" in
  *' whoami') echo deploy ;;
  *' sudo -n true') ;;
  *'uname -s; uname -m') printf 'Linux\n{arch}\n' ;;
  *'mkdir -m 700 -- '*) ;;
  *'chmod 700 '*' version') printf '%s\n' '{VERSION}' ;;
{probe}
  *" 'install' "*) ;;
  *'rm -rf -- '*) ;;
  *' -O exit '*) ;;
  *) echo "unexpected ssh invocation: $*" >&2; exit 24 ;;
esac
"#,
            log = log.display(),
            arch = env::consts::ARCH,
            probe = probe_arm(fixture.path(), &probe_document(r#""Absent""#)),
        ),
    );

    run_remote(&remote, &release).await.unwrap();

    let setup_log = fs::read_to_string(&log).unwrap();
    let transfers: Vec<_> = setup_log
        .lines()
        .filter(|line| line.starts_with("scp "))
        .collect();
    let [transfer] = transfers.as_slice() else {
        panic!("expected one transfer: {setup_log}");
    };
    assert!(
        transfer.contains("/ployzd ")
            && transfer.contains(&format!(
                "/{} deploy@[2001:db8::1]:/tmp/ployz-bootstrap-",
                daemon_archive()
            )),
        "{setup_log}"
    );
    assert!(!setup_log.contains(" -P 1 "), "{setup_log}");
    let install = setup_log
        .find(&format!(
            "'install' '--version' '{VERSION}' '--storage' 'none' '--group-user' 'deploy'"
        ))
        .expect(&setup_log);
    assert!(
        setup_log.contains("sudo env 'PLOYZ_RELEASE_DIR=/tmp/ployz-bootstrap-"),
        "{setup_log}"
    );
    let cleanup = setup_log.find("rm -rf --").expect(&setup_log);
    let close = setup_log
        .find(" -O exit deploy@2001:db8::1")
        .expect(&setup_log);
    assert!(install < cleanup && cleanup < close, "{setup_log}");
}

#[tokio::test]
async fn remote_verify_timeout_kills_the_child_and_cleans_the_stage() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let pid = fixture.path().join("preflight.pid");
    let release = release_fixture(fixture.path(), &fixture.path().join("installer.log"), 0);
    let mut remote = remote(
        fixture.path(),
        "root@host",
        &log,
        &format!(
            r#"#!/bin/sh
printf 'ssh %s\n' "$*" >> '{log}'
case "$*" in
  *' whoami') echo root ;;
  *'uname -s; uname -m') printf 'Linux\n{arch}\n' ;;
  *'mkdir -m 700 -- '*) ;;
  *'chmod 700 '*' version') echo $$ > '{pid}'; exec sleep 30 ;;
  *'rm -rf -- '*) ;;
  *' -O exit '*) ;;
  *) exit 24 ;;
esac
"#,
            log = log.display(),
            pid = pid.display(),
            arch = env::consts::ARCH,
        ),
    );
    // The fake child writes its pid in milliseconds, so a one second budget still times it out.
    remote.version_timeout = std::time::Duration::from_secs(1);

    let error = run_remote(&remote, &release).await.unwrap_err();

    assert!(
        error_chain::row(&error).contains("timed out after 1 seconds"),
        "{error}"
    );
    let log = fs::read_to_string(log).unwrap();
    assert!(log.contains("rm -rf --"), "{log}");
    let pid = fs::read_to_string(pid).unwrap().trim().to_owned();
    assert!(
        !Command::new("kill")
            .args(["-0", &pid])
            .status()
            .unwrap()
            .success(),
        "timed-out SSH child {pid} survived"
    );
}

#[tokio::test]
async fn remote_cleanup_failure_is_returned_after_successful_installation() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let release = release_fixture(fixture.path(), &fixture.path().join("installer.log"), 0);
    let remote = remote(
        fixture.path(),
        "root@host",
        &log,
        &format!(
            r#"#!/bin/sh
case "$*" in
  *' whoami') echo root ;;
  *'uname -s; uname -m') printf 'Linux\n{arch}\n' ;;
  *'mkdir -m 700 -- '*) ;;
  *'chmod 700 '*' version') printf '%s\n' '{VERSION}' ;;
{probe}
  *" 'install' "*) ;;
  *'rm -rf -- '*) exit 29 ;;
  *' -O exit '*) ;;
  *) exit 24 ;;
esac
"#,
            arch = env::consts::ARCH,
            probe = probe_arm(fixture.path(), &probe_document(r#""Absent""#)),
        ),
    );

    let error = run_remote(&remote, &release).await.unwrap_err();

    assert_eq!(
        error.to_string(),
        "remote bootstrap cleanup exited with exit status: 29"
    );
}

#[tokio::test]
async fn the_hosts_probe_refuses_before_installing_and_the_flag_reaches_the_installer() {
    let fixture = tempfile::tempdir().unwrap();
    let log = fixture.path().join("commands.log");
    let release = release_fixture(fixture.path(), &fixture.path().join("installer.log"), 0);
    let debian = r#"{"Present": {"version": "26.1.5+dfsg1", "api": "1.45",
"buildx": "0.13.1+ds1", "containerd_store": false, "live_restore": false, "error": null,
"origin": {"Package": {"system": "Deb", "distro": ["docker.io", "docker-cli", "docker-buildx"], "takes": []}},
"running_containers": 0, "images": 0}}"#;
    let mut document: ployz_core::probe_document::ProbeDocument =
        serde_json::from_str(&probe_document(debian)).unwrap();
    document.assessment = ployz_host::assess(&document.facts);
    let script = fetching_host(&log);
    let remote = remote(fixture.path(), "root@host", &log, &script);
    // ssh -tt ends the host's lines with CRLF.
    fs::write(
        fixture.path().join("probe.json"),
        document.to_json().unwrap().replace('\n', "\r\n"),
    )
    .unwrap();
    let host = remote.preflight().await.unwrap();
    let verified = Release::from_release_dir(&release, &host.architecture).unwrap();

    let error = remote
        .install_release(
            &host,
            &verified,
            VERSION,
            &StoragePreparation::None,
            &consent(),
        )
        .await
        .unwrap_err();
    let ProvisionError::Blocked(refusal) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(refusal.blockers.len(), 3);
    assert_eq!(
        refusal.fix.as_deref(),
        Some("ployz server add root@host --replace-docker")
    );
    let said = fs::read_to_string(&log).unwrap();
    assert!(!said.contains("'install' '--version'"), "{said}");

    let agreed = DockerConsent {
        given: true,
        ..consent()
    };
    remote
        .install_release(
            &host,
            &verified,
            VERSION,
            &StoragePreparation::None,
            &agreed,
        )
        .await
        .unwrap();
    let said = fs::read_to_string(&log).unwrap();
    for (start, _) in said.match_indices("/tmp/ployz-bootstrap-") {
        fs::remove_dir_all(stage_directory(&said[start..])).ok();
    }
    assert!(
        said.contains(&format!(
            "'install' '--version' '{VERSION}' '--storage' 'none' '--replace-docker'"
        )),
        "{said}"
    );
}
