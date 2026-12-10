#![expect(clippy::disallowed_methods, reason = "tests spawn their own fixtures")]

use super::*;
use crate::installer::packages::{deb_installed, dpkg_status_installed, rpm_provided};
use crate::installer::test_support::{fixture, run_contract_child_with_environment, write_script};
use ployz_core::host_preparation::{DockerOutcome, PrepStep, ZfsOutcome};
use std::{cell::Cell, env, ffi::OsString, os::unix::fs::symlink};

const ROOT: &str = "PLOYZ_INSTALLER_CONTRACT_ROOT";
const DEBIAN_KERNEL: &str = "6.1.0-28-amd64";
const AMAZON_KERNEL: &str = "6.1.186-228.376.amzn2023.x86_64";
const DEBIAN_12: &str = "NAME=\"Debian GNU/Linux\"\nVERSION_ID=\"12\"\nID=debian\n";
const UBUNTU_24: &str = "NAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\nID=ubuntu\n";
const AMAZON_LINUX_2023: &str = "NAME=\"Amazon Linux\"\nVERSION=\"2023\"\nID=\"amzn\"\nID_LIKE=\"fedora\"\nVERSION_ID=\"2023\"\n";

fn contract_root() -> PathBuf {
    PathBuf::from(env::var_os(ROOT).unwrap())
}

fn read_state(root: &Path) -> PrepState {
    serde_json::from_slice(&fs::read(root.join("data/prepare/state.json")).unwrap()).unwrap()
}

fn read_log(root: &Path) -> String {
    fs::read_to_string(root.join("commands.log")).unwrap_or_default()
}

fn host(name: &str, os_release: &str, fakes: &[(&str, &str)]) -> tempfile::TempDir {
    let fixture = fixture(name);
    let root = fixture.path();
    let commands = root.join("commands");
    fs::create_dir_all(&commands).unwrap();
    fs::create_dir_all(root.join("apt/sources.list.d")).unwrap();
    fs::create_dir_all(root.join("usr/src")).unwrap();
    fs::write(root.join("os-release"), os_release).unwrap();
    for (command, body) in fakes {
        write_script(
            &commands.join(command),
            &format!(
                "echo \"{command} $*\" >> \"$PLOYZ_INSTALLER_CONTRACT_ROOT/commands.log\"\n{body}"
            ),
        );
    }
    write_script(&commands.join("systemd-detect-virt"), "echo kvm");
    write_script(
        &commands.join("modprobe"),
        "echo \"modprobe $*\" >> \"$PLOYZ_INSTALLER_CONTRACT_ROOT/commands.log\"; exit 97",
    );
    for tool in ["mkdir", "cp", "cat", "tar", "gzip"] {
        symlink(format!("/usr/bin/{tool}"), commands.join(tool)).unwrap();
    }
    fixture
}

fn assert_nothing_installed_or_loaded(log: &str) {
    let forbidden = |line: &&str| {
        line.starts_with("dkms install")
            || line.starts_with("modprobe")
            || (line.starts_with("dnf install") && line.contains(".rpm"))
            || (line.starts_with("apt-get") && line.contains(" install -y") && line.contains("zfs"))
    };
    assert_eq!(log.lines().find(forbidden), None, "{log}");
}

/// A `dpkg` whose `-S` answers `status` for the prepared ZFS source and fails for any other path.
fn dpkg_owner(status: u8) -> String {
    format!(
        "case \"$1\" in -S) [ \"$2\" = \"$PLOYZ_INSTALLER_CONTRACT_ROOT/usr/src/zfs-2.1.11\" ] || exit 2; [ {status} = 0 ] && echo \"zfs-dkms: $2\"; [ {status} = 2 ] && echo 'dpkg-query: error: unexpected end of file in diversions' >&2; exit {status} ;; esac"
    )
}

fn dpkg_query(installed: &[&str]) -> String {
    let statuses: Vec<_> = installed
        .iter()
        .map(|package| (*package, "install ok installed"))
        .collect();
    dpkg_statuses(&statuses)
}

/// A `dpkg-query` that prints each package's `${Status}` and doesn't know any other package.
fn dpkg_statuses(statuses: &[(&str, &str)]) -> String {
    let arms: String = statuses
        .iter()
        .map(|(package, status)| format!("{package}) printf '{status}' ;; "))
        .collect();
    format!("case \"$3\" in {arms}*) exit 1 ;; esac")
}

#[tokio::test]
async fn debian_prepare_builds_the_module_without_installing_it() {
    const CASE: &str = "PLOYZ_PREPARE_DEBIAN_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        prepare_at(&InstallPaths::at(&root), false, async || Ok(()))
            .await
            .unwrap();
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    for case in ["fresh", "already-built", "foreign"] {
        let dkms = match case {
            "already-built" => {
                format!(
                    "case \"$1\" in status) echo 'zfs/2.1.11, {DEBIAN_KERNEL}, x86_64: built' ;; esac"
                )
            }
            "foreign" => {
                "case \"$*\" in 'status -m zfs -v 2.1.11') echo 'zfs/2.1.11: added' ;; esac"
                    .to_owned()
            }
            _ => String::new(),
        };
        let fixture = host(
            case,
            DEBIAN_12,
            &[
                ("uname", &format!("echo {DEBIAN_KERNEL}")),
                ("modinfo", "exit 1"),
                ("dpkg", &dpkg_owner(1)),
                // Held and half-configured packages are already here, so preparation neither
                // installs nor claims them; a removed one's left configuration is no package.
                (
                    "dpkg-query",
                    &dpkg_statuses(&[
                        ("dkms", "hold ok installed"),
                        ("perl", "install ok half-configured"),
                        ("file", "deinstall ok config-files"),
                    ]),
                ),
                (
                    "apt-get",
                    "case \"$*\" in *'download zfs-dkms') : > zfs-dkms_2.1.11-1_all.deb ;; esac",
                ),
                (
                    "dpkg-deb",
                    "mkdir -p \"$3/usr/src/zfs-2.1.11\"; printf 'PACKAGE_NAME=\"zfs\"\\nAUTOINSTALL=\"yes\"\\n' > \"$3/usr/src/zfs-2.1.11/dkms.conf\"",
                ),
                ("dkms", &dkms),
            ],
        );
        let root = fixture.path();
        run_contract_child_with_environment(
            "installer::prepare::tests::debian_prepare_builds_the_module_without_installing_it",
            root,
            OsString::from(CASE),
            OsString::from(case),
            case,
            [],
        );

        let log = read_log(root);
        assert_nothing_installed_or_loaded(&log);
        let state = read_state(root);
        assert_eq!(
            state.docker.outcome(),
            Some(&DockerOutcome::Ready),
            "{case}"
        );
        assert_eq!(state.zfs.outcome(), Some(&ZfsOutcome::Ready), "{case}");
        assert!(matches!(
            state.zfs,
            PrepStep::Finished {
                started_at: Some(_),
                ..
            }
        ));
        if case == "already-built" {
            assert!(!log.contains("apt-get"), "{case} rebuilt:\n{log}");
            assert!(state.added_packages.is_empty());
            continue;
        }
        let commands: Vec<&str> = log
            .lines()
            .filter(|line| !line.starts_with("uname") && !line.starts_with("modinfo"))
            .filter(|line| !line.starts_with("dpkg-query") && !line.starts_with("dkms status"))
            .filter(|line| !line.starts_with("dpkg -S"))
            .collect();
        let headers = format!("linux-headers-{DEBIAN_KERNEL} linux-headers-amd64");
        // A registration this Machine did not make is only built, never removed or replaced.
        let register = if case == "foreign" {
            vec![]
        } else {
            vec!["dkms add -m zfs -v 2.1.11".to_owned()]
        };
        assert_eq!(
            commands,
            [
                "dpkg --configure -a --force-confdef --force-confold".to_owned(),
                "apt-get -o DPkg::Lock::Timeout=300 update -qq".to_owned(),
                format!(
                    "apt-get -o DPkg::Lock::Timeout=300 install -y -qq --no-install-recommends {headers} file libc6-dev lsb-release"
                ),
                "apt-get -o DPkg::Lock::Timeout=300 download zfs-dkms".to_owned(),
                format!(
                    "dpkg-deb -x {0}/data/prepare/zfs/zfs-dkms_2.1.11-1_all.deb {0}/data/prepare/zfs/root",
                    root.display()
                ),
            ]
            .into_iter()
            .chain(register)
            .chain([format!("dkms build -m zfs -v 2.1.11 -k {DEBIAN_KERNEL}")])
            .collect::<Vec<_>>(),
            "{case}"
        );
        assert_eq!(
            state.added_packages,
            [
                format!("linux-headers-{DEBIAN_KERNEL}"),
                "linux-headers-amd64".into(),
                "file".into(),
                "libc6-dev".into(),
                "lsb-release".into(),
            ]
        );
        assert!(state.added_contrib_source);
        if case == "foreign" {
            assert_eq!(state.zfs_build, None);
            assert!(!root.join("usr/src/zfs-2.1.11").exists());
            continue;
        }
        assert_eq!(
            state.zfs_build,
            Some(ZfsBuild::Dkms {
                module: "zfs".into(),
                version: "2.1.11".into(),
                source_dir: root.join("usr/src/zfs-2.1.11"),
            })
        );
        assert_eq!(
            fs::read_to_string(root.join("usr/src/zfs-2.1.11/dkms.conf")).unwrap(),
            "PACKAGE_NAME=\"zfs\"\nAUTOINSTALL=\"no\"\n"
        );
        assert!(!root.join("data/machine.json").exists());
    }
}

/// Prepare rebuilds a recorded build only when the package manager says no package ships its
/// source. A package's source is only built, and an unanswered query leaves everything alone.
#[tokio::test]
async fn debian_prepare_rebuilds_a_recorded_build_only_when_no_package_ships_it() {
    const CASE: &str = "PLOYZ_PREPARE_DEBIAN_RECORDED_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        // The failing cases fail the job; the parent reads the outcome from state.json.
        let _ = prepare_at(&InstallPaths::at(&root), false, async || Ok(())).await;
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let registered = "case \"$*\" in 'status -m zfs -v 2.1.11') echo 'zfs/2.1.11: added' ;; esac";
    for (case, dpkg, dkms) in [
        ("packaged", 0, registered),
        (
            "packaged-unregistered",
            0,
            "[ \"$1\" = build ] && echo 'Error! The module/version combo: zfs-2.1.11 is not located in the DKMS tree.' >&2 && exit 3; exit 0",
        ),
        ("unpackaged", 1, registered),
        ("query-failed", 2, registered),
        ("foreign-query-failed", 2, registered),
    ] {
        let fixture = host(
            case,
            DEBIAN_12,
            &[
                ("uname", &format!("echo {DEBIAN_KERNEL}")),
                ("modinfo", "exit 1"),
                ("dpkg", &dpkg_owner(dpkg)),
                ("dpkg-query", &dpkg_query(&["dkms", "perl", "zfs-dkms"])),
                (
                    "apt-get",
                    "case \"$*\" in *'download zfs-dkms') : > zfs-dkms_2.1.11-1_all.deb ;; esac",
                ),
                (
                    "dpkg-deb",
                    "mkdir -p \"$3/usr/src/zfs-2.1.11\"; printf 'PACKAGE_NAME=\"zfs\"\\nAUTOINSTALL=\"yes\"\\n' > \"$3/usr/src/zfs-2.1.11/dkms.conf\"",
                ),
                ("dkms", dkms),
            ],
        );
        let root = fixture.path();
        let paths = InstallPaths::at(root);
        let source_dir = root.join("usr/src/zfs-2.1.11");
        fs::create_dir_all(&source_dir).unwrap();
        fs::write(source_dir.join("dkms.conf"), "package\n").unwrap();
        fs::create_dir_all(prepare_dir(&paths)).unwrap();
        let claim = claimed_build(&source_dir);
        if case != "foreign-query-failed" {
            seed(&paths, &claim);
        }
        run_contract_child_with_environment(
            "installer::prepare::tests::debian_prepare_rebuilds_a_recorded_build_only_when_no_package_ships_it",
            root,
            OsString::from(CASE),
            OsString::from(case),
            case,
            [],
        );

        let log = read_log(root);
        let dkms_changes: Vec<String> = log
            .lines()
            .filter(|line| line.starts_with("dkms") && !line.starts_with("dkms status"))
            .map(str::to_owned)
            .collect();
        let build = format!("dkms build -m zfs -v 2.1.11 -k {DEBIAN_KERNEL}");
        let conf = fs::read_to_string(source_dir.join("dkms.conf")).unwrap();
        let state = read_state(root);
        let failure = state.zfs.outcome().map(zfs_summary).unwrap_or_default();
        match case {
            // A registration this Machine didn't make is only built, even when its owner is unknown.
            "packaged" | "foreign-query-failed" => {
                assert_eq!(dkms_changes, [build], "{log}");
                assert_eq!(conf, "package\n");
                assert_eq!(state.zfs.outcome(), Some(&ZfsOutcome::Ready));
                assert_eq!(state.zfs_build, None);
            }
            "packaged-unregistered" => {
                assert_eq!(dkms_changes, [build], "{log}");
                assert_eq!(conf, "package\n");
                assert!(
                    failure.contains(&format!(
                        "the zfs-dkms package owns {}",
                        source_dir.display()
                    )) && failure.contains("`dpkg-reconfigure zfs-dkms`"),
                    "{failure}"
                );
            }
            "unpackaged" => {
                assert_eq!(
                    dkms_changes,
                    [
                        "dkms remove -m zfs -v 2.1.11 --all".to_owned(),
                        "dkms add -m zfs -v 2.1.11".to_owned(),
                        build,
                    ],
                    "{log}"
                );
                assert_eq!(conf, "PACKAGE_NAME=\"zfs\"\nAUTOINSTALL=\"no\"\n");
                assert_eq!(state.zfs.outcome(), Some(&ZfsOutcome::Ready));
                assert_eq!(state.zfs_build, claim.zfs_build);
            }
            _ => {
                assert!(dkms_changes.is_empty(), "{log}");
                assert_eq!(conf, "package\n");
                assert!(
                    failure.contains("couldn't tell whether a package owns")
                        && failure.contains("unexpected end of file"),
                    "{failure}"
                );
                assert_eq!(state.zfs_build, claim.zfs_build);
            }
        }
    }
}

#[tokio::test]
async fn ubuntu_prepare_downloads_zfs_without_installing_it() {
    const CASE: &str = "PLOYZ_PREPARE_UBUNTU_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        prepare_at(&InstallPaths::at(&root), false, async || Ok(()))
            .await
            .unwrap();
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let fixture = host(
        "ubuntu",
        UBUNTU_24,
        &[
            ("uname", "echo 6.8.0-45-generic"),
            ("modinfo", "exit 0"),
            ("dpkg", ""),
            ("apt-get", ""),
        ],
    );
    let root = fixture.path();
    run_contract_child_with_environment(
        "installer::prepare::tests::ubuntu_prepare_downloads_zfs_without_installing_it",
        root,
        OsString::from(CASE),
        OsString::from("ubuntu"),
        "ubuntu",
        [],
    );

    let log = read_log(root);
    assert_nothing_installed_or_loaded(&log);
    let apt: Vec<&str> = log
        .lines()
        .filter(|line| line.starts_with("apt-get") || line.starts_with("dpkg "))
        .collect();
    assert_eq!(
        apt,
        [
            "dpkg --configure -a --force-confdef --force-confold",
            "apt-get -o DPkg::Lock::Timeout=300 update -qq",
            "apt-get -o DPkg::Lock::Timeout=300 install --download-only -y -qq zfsutils-linux",
        ]
    );
    let state = read_state(root);
    assert_eq!(state.zfs.outcome(), Some(&ZfsOutcome::Ready));
    assert!(state.added_packages.is_empty());
    assert_eq!(
        state.zfs_build,
        Some(ZfsBuild::Ubuntu {
            downloaded: vec!["zfsutils-linux".into()]
        })
    );
}

#[test]
fn amazon_linux_build_stops_at_dkms_build() {
    use sha2::{Digest, Sha256};

    const CASE: &str = "PLOYZ_PREPARE_AMAZON_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        let paths = InstallPaths::at(&root);
        let os = os_release::read(&paths.os_release).unwrap();
        let sha256 = hex::encode(Sha256::digest(fs::read(root.join("tarball")).unwrap()));
        let mut job = opened(&paths);
        fs::create_dir_all(prepare_dir(&paths)).unwrap();
        build_amazon_zfs(&paths, &mut job, &os, AMAZON_KERNEL, &sha256).unwrap();
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let fixture = host(
        "amazon",
        AMAZON_LINUX_2023,
        &[
            (
                "dnf",
                "case \"$*\" in *repoquery*) echo kernel-devel-1:6.1.186 ;; esac",
            ),
            (
                "rpm",
                "case \"$1 ${3-}\" in *' make') exit 0 ;; -qf*) [ \"$2\" = \"$PLOYZ_INSTALLER_CONTRACT_ROOT/usr/src/zfs-2.4.4\" ] || exit 2; echo \"file $2 is not owned by any package\" ;; esac; exit 1",
            ),
            (
                "curl",
                "while [ \"$1\" != -o ]; do shift; done\ncat < \"$PLOYZ_INSTALLER_CONTRACT_ROOT/tarball\" > \"$2\"",
            ),
            (
                "make",
                "for package in zfs-2.4.4-1.x86_64 zfs-dkms-2.4.4-1.noarch libzfs7-2.4.4-1.x86_64 libzpool7-2.4.4-1.x86_64 libnvpair3-2.4.4-1.x86_64 libuutil3-2.4.4-1.x86_64; do : > \"$package.rpm\"; done",
            ),
            ("rpm2cpio", "echo archive"),
            (
                "cpio",
                "cat > /dev/null\nmkdir -p \"$3/usr/src/zfs-2.4.4\"\n: > \"$3/usr/src/zfs-2.4.4/dkms.conf\"",
            ),
            ("dkms", ""),
        ],
    );
    let root = fixture.path();
    let release = root.join("release/zfs-2.4.4");
    fs::create_dir_all(&release).unwrap();
    write_script(&release.join("configure"), "exit 0");
    let status = Command::new("tar")
        .arg("-czf")
        .arg(root.join("tarball"))
        .arg("-C")
        .arg(root.join("release"))
        .arg("zfs-2.4.4")
        .status()
        .unwrap();
    assert!(status.success());
    run_contract_child_with_environment(
        "installer::prepare::tests::amazon_linux_build_stops_at_dkms_build",
        root,
        OsString::from(CASE),
        OsString::from("amazon"),
        "amazon",
        [],
    );

    let log = read_log(root);
    assert_nothing_installed_or_loaded(&log);
    let dnf_installs: Vec<&str> = log
        .lines()
        .filter(|line| line.starts_with("dnf install"))
        .collect();
    let [dnf_install] = dnf_installs.as_slice() else {
        panic!("expected one dnf install: {log}");
    };
    assert!(
        dnf_install.starts_with(&format!(
            "dnf install -y kernel-devel-uname-r = {AMAZON_KERNEL}"
        )) && !dnf_install.contains(" make"),
        "{log}"
    );
    assert!(log.contains("dkms add -m zfs -v 2.4.4"), "{log}");
    assert!(
        log.contains(&format!("dkms build -m zfs -v 2.4.4 -k {AMAZON_KERNEL}")),
        "{log}"
    );
    let state = read_state(root);
    assert!(state.added_packages.contains(&kernel_devel(AMAZON_KERNEL)));
    assert!(!state.added_packages.contains(&"make".to_owned()));
}

#[tokio::test]
async fn a_held_lock_exits_without_doing_anything() {
    let fixture = fixture("held-lock");
    let paths = InstallPaths::at(fixture.path());
    let held = lock(&paths, Wait::No).unwrap().unwrap();
    let ran = Cell::new(false);
    prepare_at(&paths, false, async || {
        ran.set(true);
        Ok(())
    })
    .await
    .unwrap();
    drop(held);
    assert!(!ran.get());
    assert!(!state_path(&paths).exists());
}

#[tokio::test]
async fn a_refused_host_records_zfs_skipped() {
    const CASE: &str = "PLOYZ_PREPARE_REFUSED_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        prepare_at(&InstallPaths::at(&root), false, async || Ok(()))
            .await
            .unwrap();
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let fixture = host(
        "refused",
        "PRETTY_NAME=\"Debian GNU/Linux 11 (bullseye)\"\nNAME=\"Debian GNU/Linux\"\nVERSION_ID=\"11\"\nID=debian\n",
        &[("dpkg", "")],
    );
    let root = fixture.path();
    run_contract_child_with_environment(
        "installer::prepare::tests::a_refused_host_records_zfs_skipped",
        root,
        OsString::from(CASE),
        OsString::from("refused"),
        "refused",
        [],
    );
    assert_eq!(
        read_log(root),
        "dpkg --configure -a --force-confdef --force-confold\n"
    );
    let state = read_state(root);
    assert_eq!(state.docker.outcome(), Some(&DockerOutcome::Ready));
    assert_eq!(
        state.zfs.outcome(),
        Some(&ZfsOutcome::Skipped {
            reason: "Managed volumes need Ubuntu LTS, Debian 12–13 or Amazon Linux 2023; this Server runs Debian 11. Use one of those, or add `--storage none`.".into()
        })
    );
}

/// Only a refusal at the ZFS storage stage skips ZFS; any other refusal or failure fails it.
#[test]
fn zfs_is_skipped_only_by_a_storage_stage_refusal() {
    let fixture = fixture("zfs-step-outcomes");
    let paths = InstallPaths::at(fixture.path());
    let mut job = opened(&paths);

    fs::write(
        &paths.os_release,
        "NAME=\"Debian GNU/Linux\"\nVERSION_ID=\"11\"\nID=debian\n",
    )
    .unwrap();
    assert_eq!(
        zfs_step(&paths, &mut job),
        ZfsOutcome::Skipped {
            reason: "Managed volumes need Ubuntu LTS, Debian 12–13 or Amazon Linux 2023; this Server runs Debian 11. Use one of those, or add `--storage none`.".into()
        }
    );

    fs::write(&paths.os_release, "NAME=\"Mystery\"\n").unwrap();
    assert_eq!(
        zfs_step(&paths, &mut job),
        ZfsOutcome::Failed {
            message: "identify Linux distribution: Could not identify the Linux distribution"
                .into()
        }
    );

    fs::remove_file(&paths.os_release).unwrap();
    assert_eq!(
        zfs_step(&paths, &mut job),
        ZfsOutcome::Failed {
            message: "identify Linux distribution: No such file or directory (os error 2)".into()
        }
    );

    fs::write(&paths.os_release, UBUNTU_24).unwrap();
    fs::create_dir_all(paths.proc_dir.join("vz")).unwrap();
    assert_eq!(
        zfs_step(&paths, &mut job),
        ZfsOutcome::Skipped {
            reason: "OpenVZ does not allow this Machine to load the host ZFS kernel module".into()
        }
    );

    fs::write(&paths.os_release, DEBIAN_12).unwrap();
    fs::create_dir_all(&paths.secure_boot).unwrap();
    assert_eq!(
        zfs_step(&paths, &mut job),
        ZfsOutcome::Failed {
            message: "read Secure Boot state: Is a directory (os error 21)".into()
        }
    );
}

/// An Amazon Linux whose repositories offer no `kernel-devel` for the running kernel can't
/// build ahead, which skips ZFS rather than failing it.
#[test]
fn a_prebuild_without_kernel_devel_is_skipped() {
    const CASE: &str = "PLOYZ_PREPARE_NO_KERNEL_DEVEL_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        let paths = InstallPaths::at(&root);
        let mut job = opened(&paths);
        assert_eq!(
            zfs_step(&paths, &mut job),
            ZfsOutcome::Skipped {
                reason: format!(
                    "Amazon Linux 2023 has no kernel-devel package for the running kernel {AMAZON_KERNEL}, so ZFS can't be built for it. Update the kernel, reboot, and retry, or add `--storage none`."
                )
            }
        );
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let fixture = host(
        "no-kernel-devel",
        AMAZON_LINUX_2023,
        &[
            ("uname", &format!("echo {AMAZON_KERNEL}")),
            ("dnf", "exit 0"),
        ],
    );
    run_contract_child_with_environment(
        "installer::prepare::tests::a_prebuild_without_kernel_devel_is_skipped",
        fixture.path(),
        OsString::from(CASE),
        OsString::from("no-kernel-devel"),
        "no-kernel-devel",
        [],
    );
    assert_eq!(
        read_log(fixture.path()),
        format!(
            "uname -r\ndnf -q repoquery --whatprovides kernel-devel-uname-r = {AMAZON_KERNEL}\n"
        )
    );
}

#[tokio::test]
async fn skip_zfs_records_off_and_a_docker_failure_fails_the_job() {
    let fixture = fixture("skip-zfs");
    let paths = InstallPaths::at(fixture.path());
    let result = prepare_at(&paths, true, async || Err("no systemd".into())).await;
    assert!(
        matches!(&result, Err(Error::Refused { message, .. }) if message == "Docker failed (no systemd), ZFS off"),
        "{result:?}"
    );
    let state = read_state(fixture.path());
    assert_eq!(
        state.docker.outcome(),
        Some(&DockerOutcome::Failed {
            message: "no systemd".into()
        })
    );
    assert_eq!(state.zfs.outcome(), Some(&ZfsOutcome::Off));
}

#[test]
fn discard_removes_only_what_preparation_added() {
    const CASE: &str = "PLOYZ_PREPARE_DISCARD_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        discard_at(&InstallPaths::at(&root)).unwrap();
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    for (name, installed) in [
        ("discard", &[][..]),
        ("tools-only", &["zfsutils-linux"][..]),
    ] {
        discard_removes_only_what_preparation_added_case(CASE, name, installed);
    }
}

fn discard_removes_only_what_preparation_added_case(case: &str, name: &str, installed: &[&str]) {
    let fixture = host(
        name,
        DEBIAN_12,
        &[
            ("apt-get", ""),
            ("dpkg", &dpkg_owner(1)),
            ("dpkg-query", &dpkg_query(installed)),
            (
                "dkms",
                "case \"$1\" in status) echo 'zfs/2.1.11: added' ;; esac",
            ),
        ],
    );
    let root = fixture.path();
    let paths = InstallPaths::at(root);
    let source_dir = root.join("usr/src/zfs-2.1.11");
    fs::create_dir_all(&source_dir).unwrap();
    fs::create_dir_all(root.join("usr/src/linux-headers-6.1.0-28-amd64")).unwrap();
    fs::create_dir_all(prepare_dir(&paths).join("zfs/root")).unwrap();
    let contrib = debian_contrib_source(&paths.apt_dir);
    fs::write(&contrib, "Components: contrib\n").unwrap();
    let state = PrepState {
        docker: PrepStep::Finished {
            started_at: None,
            finished_at: now(),
            outcome: DockerOutcome::Ready,
        },
        zfs: PrepStep::Finished {
            started_at: None,
            finished_at: now(),
            outcome: ZfsOutcome::Ready,
        },
        added_packages: vec!["linux-headers-amd64".into(), "lsb-release".into()],
        zfs_build: Some(ZfsBuild::Dkms {
            module: "zfs".into(),
            version: "2.1.11".into(),
            source_dir: source_dir.clone(),
        }),
        added_contrib_source: true,
        interrupted: vec![],
    };
    seed(&paths, &state);
    run_contract_child_with_environment(
        "installer::prepare::tests::discard_removes_only_what_preparation_added",
        root,
        OsString::from(case),
        OsString::from(name),
        name,
        [],
    );

    let log = read_log(root);
    let changes: Vec<&str> = log
        .lines()
        .filter(|line| {
            !line.starts_with("dkms status")
                && !line.starts_with("dpkg-query")
                && !line.starts_with("dpkg -S")
        })
        .collect();
    assert_eq!(
        changes,
        [
            "dkms remove -m zfs -v 2.1.11 --all",
            "apt-get -o DPkg::Lock::Timeout=300 remove -y -qq linux-headers-amd64 lsb-release",
        ]
    );
    assert!(!source_dir.exists());
    assert!(!prepare_dir(&paths).join("zfs").exists());
    assert!(!contrib.exists());
    assert!(root.join("usr/src/linux-headers-6.1.0-28-amd64").exists());
    let state = read_state(root);
    assert_eq!(state.docker.outcome(), Some(&DockerOutcome::Ready));
    assert_eq!(state.zfs.outcome(), Some(&ZfsOutcome::Off));
    assert!(state.added_packages.is_empty());
    assert_eq!(state.zfs_build, None);
}

/// A Machine whose OS is none of the supported ones has no package manager of its own, and a
/// discard removes what preparation added with apt-get, as it always has.
#[test]
fn discard_on_an_unrecognised_os_removes_packages_with_apt_get() {
    const CASE: &str = "PLOYZ_PREPARE_DISCARD_UNKNOWN_OS_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        discard_in_child(&name);
        return;
    }

    let fixture = host(
        "unknown-os",
        "NAME=\"Mystery\"\nID=mystery\n",
        &[("apt-get", ""), ("dpkg-query", &dpkg_query(&[]))],
    );
    let root = fixture.path();
    seed(
        &InstallPaths::at(root),
        &PrepState {
            added_packages: vec!["dkms".into(), "lsb-release".into()],
            ..PrepState::default()
        },
    );
    run_contract_child_with_environment(
        "installer::prepare::tests::discard_on_an_unrecognised_os_removes_packages_with_apt_get",
        root,
        OsString::from(CASE),
        OsString::from("unknown-os"),
        "unknown-os",
        [],
    );
    assert_eq!(
        host_changes(root),
        ["apt-get -o DPkg::Lock::Timeout=300 remove -y -qq dkms lsb-release"]
    );
}

fn claimed_build(source_dir: &Path) -> PrepState {
    PrepState {
        added_packages: vec!["dkms".into(), "lsb-release".into()],
        zfs_build: Some(ZfsBuild::Dkms {
            module: "zfs".into(),
            version: "2.1.11".into(),
            source_dir: source_dir.to_owned(),
        }),
        ..PrepState::default()
    }
}

/// Puts `state` on disk as ployzd saves it.
fn seed(paths: &InstallPaths, state: &PrepState) {
    fs::create_dir_all(prepare_dir(paths)).unwrap();
    crate::filesystem::atomic_write(&state_path(paths), &encode_state(state).unwrap(), 0o644)
        .unwrap();
}

fn opened(paths: &InstallPaths) -> Job {
    let Fact::Known(job) = Job::open(paths) else {
        panic!("the record reads");
    };
    job
}

#[test]
fn discard_leaves_a_build_its_package_ships_alone() {
    const CASE: &str = "PLOYZ_PREPARE_DISCARD_OWNED_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        discard_in_child(&name);
        return;
    }

    let (fixture, source_dir) = discard_beside_installed_zfs(
        "installer::prepare::tests::discard_leaves_a_build_its_package_ships_alone",
        CASE,
        "source-owned",
        &dpkg_query(&["dkms"]),
        &dpkg_owner(0),
    );
    let root = fixture.path();
    assert!(host_changes(root).is_empty(), "{}", read_log(root));
    assert!(source_dir.exists());
    assert_eq!(
        read_state(root).zfs_build,
        claimed_build(&source_dir).zfs_build
    );
}

#[test]
fn discard_removes_another_versions_build_but_keeps_the_packages_zfs_dkms_needs() {
    const CASE: &str = "PLOYZ_PREPARE_DISCARD_OTHER_VERSION_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        discard_in_child(&name);
        return;
    }

    // Removing dkms would take zfs-dkms with it in any of these states: a held or deselected
    // package is still installed, and a half-configured one is still there to remove.
    for (name, zfs_dkms) in [
        ("other-version-installed", "install ok installed"),
        ("other-version-held", "hold ok installed"),
        ("other-version-deinstall", "deinstall ok installed"),
        ("other-version-purge", "purge ok installed"),
        (
            "other-version-half-configured",
            "install ok half-configured",
        ),
        ("other-version-unpacked", "install ok unpacked"),
        (
            "other-version-reinstreq",
            "install reinstreq half-installed",
        ),
    ] {
        let (fixture, source_dir) = discard_beside_installed_zfs(
            "installer::prepare::tests::discard_removes_another_versions_build_but_keeps_the_packages_zfs_dkms_needs",
            CASE,
            name,
            &dpkg_statuses(&[("zfs-dkms", zfs_dkms), ("dkms", "install ok installed")]),
            "exit 1",
        );
        let root = fixture.path();
        assert_eq!(
            host_changes(root),
            ["dkms remove -m zfs -v 2.1.11 --all"],
            "{name}: {}",
            read_log(root)
        );
        assert!(!source_dir.exists(), "{name}");
        let state = read_state(root);
        assert_eq!(state.zfs_build, None, "{name}");
        assert!(state.added_packages.is_empty(), "{name}");
    }

    // Only zfs-dkms's left configuration remains, so the build packages go.
    let (fixture, _) = discard_beside_installed_zfs(
        "installer::prepare::tests::discard_removes_another_versions_build_but_keeps_the_packages_zfs_dkms_needs",
        CASE,
        "other-version-config-files",
        &dpkg_statuses(&[("zfs-dkms", "deinstall ok config-files")]),
        "exit 1",
    );
    let root = fixture.path();
    assert_eq!(
        host_changes(root),
        [
            "dkms remove -m zfs -v 2.1.11 --all",
            "apt-get -o DPkg::Lock::Timeout=300 remove -y -qq dkms lsb-release",
        ],
        "{}",
        read_log(root)
    );
}

/// Anything but dpkg's three-word status is no answer, so discard refuses rather than reading it
/// as "not installed".
#[test]
fn dpkg_status_without_three_words_is_no_answer() {
    assert_eq!(dpkg_status_installed("hold ok installed"), Some(true));
    assert_eq!(
        dpkg_status_installed("unknown ok not-installed"),
        Some(false)
    );
    assert_eq!(dpkg_status_installed(""), None);
    assert_eq!(dpkg_status_installed("installed"), None);
}

#[test]
fn discard_keeps_a_build_whose_owner_is_unknown() {
    const CASE: &str = "PLOYZ_PREPARE_DISCARD_UNKNOWN_OWNER_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        let error = discard_at(&InstallPaths::at(&root)).unwrap_err();
        fs::write(root.join("discard-error"), error.to_string()).unwrap();
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let (fixture, source_dir) = discard_beside_installed_zfs(
        "installer::prepare::tests::discard_keeps_a_build_whose_owner_is_unknown",
        CASE,
        "owner-unknown",
        &dpkg_query(&["dkms"]),
        &dpkg_owner(2),
    );
    let root = fixture.path();
    assert!(host_changes(root).is_empty(), "{}", read_log(root));
    assert!(source_dir.exists());
    let error = fs::read_to_string(root.join("discard-error")).unwrap();
    assert!(
        error.contains("couldn't tell whether a package owns"),
        "{error}"
    );
    assert_eq!(
        read_state(root).zfs_build,
        claimed_build(&source_dir).zfs_build
    );
}

/// On Amazon Linux, discard removes a build only on rpm's English negative for its source alone,
/// and removes packages only once rpm says zfs-dkms isn't installed.
#[test]
fn amazon_linux_discard_needs_rpms_plain_answer() {
    const CASE: &str = "PLOYZ_PREPARE_DISCARD_RPM_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        if let Err(error) = discard_at(&InstallPaths::at(&root)) {
            fs::write(root.join("discard-error"), error.to_string()).unwrap();
        }
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let english = "echo \"file $2 is not owned by any package\"";
    let german = "echo \"Die Datei $2 gehört zu keinem Paket\"";
    let not_installed = "echo 'package zfs-dkms is not installed'";
    let database_error = "echo 'error: cannot open Packages database in /var/lib/rpm' >&2";
    for (case, owner, installed) in [
        (
            "unowned",
            format!("if [ \"$LC_ALL\" = C ]; then {english}; else {german}; fi"),
            not_installed.to_owned(),
        ),
        (
            "database-error",
            format!("{english}; {database_error}"),
            not_installed.to_owned(),
        ),
        ("localized", german.to_owned(), not_installed.to_owned()),
        (
            "package-query-failed",
            english.to_owned(),
            format!("{not_installed}; {database_error}"),
        ),
    ] {
        let fixture = host(
            case,
            AMAZON_LINUX_2023,
            &[
                (
                    "rpm",
                    &format!(
                        "case \"$1\" in -qf) [ \"$2\" = \"$PLOYZ_INSTALLER_CONTRACT_ROOT/usr/src/zfs-2.1.11\" ] || exit 2; {owner} ;; -q) {installed} ;; esac; exit 1"
                    ),
                ),
                ("dnf", ""),
                (
                    "dkms",
                    "case \"$1\" in status) echo 'zfs/2.1.11: added' ;; esac",
                ),
            ],
        );
        let root = fixture.path();
        let paths = InstallPaths::at(root);
        let source_dir = root.join("usr/src/zfs-2.1.11");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(prepare_dir(&paths)).unwrap();
        let claim = claimed_build(&source_dir);
        seed(&paths, &claim);
        run_contract_child_with_environment(
            "installer::prepare::tests::amazon_linux_discard_needs_rpms_plain_answer",
            root,
            OsString::from(CASE),
            OsString::from(case),
            case,
            [(OsString::from("LC_ALL"), OsString::from("de_DE.UTF-8"))],
        );

        let log = read_log(root);
        let changes: Vec<&str> = log
            .lines()
            .filter(|line| !line.starts_with("dkms status") && !line.starts_with("rpm"))
            .collect();
        let error = fs::read_to_string(root.join("discard-error")).unwrap_or_default();
        let state = read_state(root);
        match case {
            "unowned" => {
                assert_eq!(
                    changes,
                    [
                        "dkms remove -m zfs -v 2.1.11 --all",
                        "dnf remove -y dkms lsb-release"
                    ],
                    "{log}"
                );
                assert!(!source_dir.exists());
                assert_eq!(state.zfs_build, None);
            }
            _ => {
                assert!(changes.is_empty(), "{case}: {log}");
                assert!(source_dir.exists(), "{case}");
                assert_eq!(state.zfs_build, claim.zfs_build, "{case}");
                let refusal = if case == "package-query-failed" {
                    "couldn't tell whether zfs-dkms is installed"
                } else {
                    "couldn't tell whether a package owns"
                };
                assert!(error.contains(refusal), "{case}: {error}");
            }
        }
    }
}

fn discard_in_child(name: &str) {
    let root = contract_root();
    discard_at(&InstallPaths::at(&root)).unwrap();
    fs::write(root.join("child-completed"), name).unwrap();
}

fn host_changes(root: &Path) -> Vec<String> {
    read_log(root)
        .lines()
        .filter(|line| {
            !line.starts_with("dkms status")
                && !line.starts_with("dpkg-query")
                && !line.starts_with("dpkg -S")
        })
        .map(str::to_owned)
        .collect()
}

fn discard_beside_installed_zfs(
    test: &str,
    case: &str,
    name: &str,
    dpkg_query: &str,
    dpkg: &str,
) -> (tempfile::TempDir, PathBuf) {
    let fixture = host(
        name,
        DEBIAN_12,
        &[
            ("apt-get", ""),
            ("dpkg-query", dpkg_query),
            ("dpkg", dpkg),
            (
                "dkms",
                "case \"$1\" in status) echo 'zfs/2.1.11, 6.1.0-28-amd64, x86_64: installed' ;; esac",
            ),
        ],
    );
    let root = fixture.path();
    let paths = InstallPaths::at(root);
    let source_dir = root.join("usr/src/zfs-2.1.11");
    fs::create_dir_all(&source_dir).unwrap();
    fs::create_dir_all(prepare_dir(&paths)).unwrap();
    seed(&paths, &claimed_build(&source_dir));
    run_contract_child_with_environment(
        test,
        root,
        OsString::from(case),
        OsString::from(name),
        name,
        [],
    );
    (fixture, source_dir)
}

/// Discard removes the contrib source only when preparation wrote it; one a full install left
/// stays.
#[test]
fn discard_keeps_a_contrib_source_preparation_did_not_add() {
    const CASE: &str = "PLOYZ_PREPARE_DISCARD_FOREIGN_CONTRIB_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        discard_at(&InstallPaths::at(&root)).unwrap();
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let fixture = host(
        "discard-foreign-contrib",
        DEBIAN_12,
        &[("apt-get", ""), ("dpkg-query", &dpkg_query(&[]))],
    );
    let root = fixture.path();
    let contrib = debian_contrib_source(&InstallPaths::at(root).apt_dir);
    fs::write(&contrib, "Components: contrib\n").unwrap();
    run_contract_child_with_environment(
        "installer::prepare::tests::discard_keeps_a_contrib_source_preparation_did_not_add",
        root,
        OsString::from(CASE),
        OsString::from("discard-foreign-contrib"),
        "discard-foreign-contrib",
        [],
    );
    assert!(contrib.exists());
    assert_eq!(read_log(root), "");
}

/// A child that outlives its preparation run keeps the lock, so a retry can't start a second
/// build beside it.
#[test]
fn the_lock_outlives_its_holder_in_a_child() {
    // The lock is meant to be inherited, so a child another test spawns while it is held
    // keeps it too. Run alone in a child, where no other test spawns.
    const CASE: &str = "PLOYZ_PREPARE_LOCK_CHILD_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        let paths = InstallPaths::at(&root);
        let held = lock(&paths, Wait::No).unwrap().unwrap();
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        drop(held);
        let contended = lock(&paths, Wait::No).unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(contended, "the lock fell with its holder while a child ran");
        assert!(lock(&paths, Wait::No).unwrap().is_some());
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let fixture = fixture("lock-child");
    let root = fixture.path();
    fs::create_dir_all(root.join("commands")).unwrap();
    symlink("/usr/bin/sleep", root.join("commands/sleep")).unwrap();
    run_contract_child_with_environment(
        "installer::prepare::tests::the_lock_outlives_its_holder_in_a_child",
        root,
        OsString::from(CASE),
        OsString::from("lock-child"),
        "lock-child",
        [],
    );
}

/// Whether `root` is on a filesystem that keeps flocks and record locks local and apart, the
/// premise of [`marked`], as the check-in loop of releases before Fleet Tokens were removed reads
/// the mark. Off it a test that asks `marked` is skipped.
fn locks_stay_local(root: &Path) -> bool {
    use nix::sys::statfs::{
        BTRFS_SUPER_MAGIC, EXT4_SUPER_MAGIC, FsType, OVERLAYFS_SUPER_MAGIC, TMPFS_MAGIC,
        XFS_SUPER_MAGIC, statfs,
    };
    let filesystem = statfs(root).unwrap().filesystem_type();
    let local = [
        EXT4_SUPER_MAGIC,
        XFS_SUPER_MAGIC,
        BTRFS_SUPER_MAGIC,
        TMPFS_MAGIC,
        OVERLAYFS_SUPER_MAGIC,
        FsType(0x2fc1_2fc1),
    ]
    .contains(&filesystem);
    if !local {
        eprintln!(
            "skipped: {} is on a filesystem of type {:#x}, whose locks aren't local",
            root.display(),
            filesystem.0
        );
    }
    local
}

/// Whether the lock carries a write lock that names no pid, as an open file description lock
/// does, asked from an open file of its own. Check-in also requires the lock file's owner and mode,
/// a whole-file range and a local filesystem; this asks none of that.
fn marked(paths: &InstallPaths) -> bool {
    let probe = File::open(paths.layout.prepare_lock()).unwrap();
    let mut held = nix::libc::flock {
        l_type: nix::libc::F_WRLCK as nix::libc::c_short,
        l_whence: nix::libc::SEEK_SET as nix::libc::c_short,
        l_start: 0,
        l_len: 0,
        l_pid: 0,
    };
    nix::fcntl::fcntl(probe.as_raw_fd(), FcntlArg::F_OFD_GETLK(&mut held)).unwrap();
    held.l_type == nix::libc::F_WRLCK as nix::libc::c_short && held.l_pid == -1
}

#[tokio::test]
async fn a_running_preparation_marks_its_lock() {
    // The lock is meant to be inherited, so a child another test spawns while it is held
    // keeps it too. Run alone in a child, where no other test spawns.
    const CASE: &str = "PLOYZ_PREPARE_MARKED_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        let paths = InstallPaths::at(&root);
        let marked_while_running = Cell::new(false);
        prepare_at(&paths, true, async || {
            marked_while_running.set(marked(&paths));
            Ok(())
        })
        .await
        .unwrap();
        assert!(marked_while_running.get());
        assert!(!marked(&paths));
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let fixture = fixture("marked");
    let root = fixture.path();
    if !locks_stay_local(root) {
        return;
    }
    fs::create_dir_all(root.join("commands")).unwrap();
    run_contract_child_with_environment(
        "installer::prepare::tests::a_running_preparation_marks_its_lock",
        root,
        OsString::from(CASE),
        OsString::from("marked"),
        "marked",
        [],
    );
}

/// A build child that outlives its preparation run keeps the mark, as it keeps the lock.
#[tokio::test]
async fn the_mark_outlives_the_run_in_a_child_holding_the_lock() {
    // The lock is meant to be inherited, so a child another test spawns while it is held
    // keeps it too. Run alone in a child, where no other test spawns.
    const CASE: &str = "PLOYZ_PREPARE_MARK_CHILD_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        let paths = InstallPaths::at(&root);
        let child = std::cell::RefCell::new(None);
        prepare_at(&paths, true, async || {
            *child.borrow_mut() = Some(Command::new("sleep").arg("30").spawn().unwrap());
            Ok(())
        })
        .await
        .unwrap();
        let outlived = marked(&paths);
        let mut child = child.into_inner().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(outlived, "the mark fell with its run while a child ran");
        assert!(!marked(&paths));
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let fixture = fixture("mark-child");
    let root = fixture.path();
    if !locks_stay_local(root) {
        return;
    }
    fs::create_dir_all(root.join("commands")).unwrap();
    symlink("/usr/bin/sleep", root.join("commands/sleep")).unwrap();
    run_contract_child_with_environment(
        "installer::prepare::tests::the_mark_outlives_the_run_in_a_child_holding_the_lock",
        root,
        OsString::from(CASE),
        OsString::from("mark-child"),
        "mark-child",
        [],
    );
}

/// Only a preparation run marks the lock: an install waiting for one, and a discard, take the
/// same lock unmarked.
#[test]
fn waiting_installs_and_discards_leave_no_mark() {
    let fixture = fixture("unmarked");
    if !locks_stay_local(fixture.path()) {
        return;
    }
    let paths = InstallPaths::at(fixture.path());
    fs::create_dir_all(prepare_dir(&paths)).unwrap();
    seed(&paths, &PrepState::default());
    let marked_while_installing = Cell::new(true);
    install_waiting_for_preparation(&paths, PackageManager::Apt, || {
        marked_while_installing.set(marked(&paths));
        Ok(())
    })
    .unwrap();
    assert!(!marked_while_installing.get());
    // A discard takes the lock this way, waiting for any run.
    let _discarding = lock(&paths, Wait::Yes).unwrap();
    assert!(!marked(&paths));
}

/// A Docker that `docker.socket` would start but that doesn't answer isn't ready: the step asks
/// it the way install does.
#[tokio::test]
async fn docker_step_asks_a_socket_activated_docker() {
    const CASE: &str = "PLOYZ_PREPARE_DOCKER_SOCKET_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        let result = docker_step(&InstallPaths::at(&root)).await;
        assert_eq!(
            result,
            Err("checking Docker: Docker is installed but not running. Start it (systemctl start docker) and run this again.".into())
        );
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let fixture = host(
        "docker-socket",
        UBUNTU_24,
        &[
            ("dockerd", "exit 0"),
            ("docker", "exit 1"),
            // docker.socket listens; docker.service failed the last time it ran.
            (
                "systemctl",
                "case \"$1 $2 $3\" in \"is-active --quiet docker.socket\"|\"is-failed --quiet docker.service\") exit 0 ;; *) exit 3 ;; esac",
            ),
        ],
    );
    let root = fixture.path();
    run_contract_child_with_environment(
        "installer::prepare::tests::docker_step_asks_a_socket_activated_docker",
        root,
        OsString::from(CASE),
        OsString::from("docker-socket"),
        "docker-socket",
        [],
    );
    assert!(
        read_log(root).contains("docker version"),
        "{}",
        read_log(root)
    );
}

#[tokio::test]
async fn a_step_left_installing_is_redone_and_recorded() {
    let fixture = fixture("interrupted");
    let paths = InstallPaths::at(fixture.path());
    fs::create_dir_all(prepare_dir(&paths)).unwrap();
    let started = now();
    seed(
        &paths,
        &PrepState {
            docker: PrepStep::Running {
                started_at: started.clone(),
            },
            zfs: PrepStep::Running {
                started_at: started,
            },
            ..PrepState::default()
        },
    );
    let ran = Cell::new(false);
    prepare_at(&paths, true, async || {
        ran.set(true);
        Ok(())
    })
    .await
    .unwrap();
    assert!(ran.get());
    let state = read_state(fixture.path());
    assert_eq!(state.interrupted, ["docker", "zfs"]);
    assert_eq!(state.docker.outcome(), Some(&DockerOutcome::Ready));
    assert_eq!(state.zfs.outcome(), Some(&ZfsOutcome::Off));
}

/// What `load` does with the shapes of `state.json` the whole record refuses (the table is in
/// `ployz_core::host_preparation`'s tests): it starts from nothing.
#[test]
fn a_state_file_ployzd_cannot_read_back_loads_as_nothing_prepared() {
    const STEPS: &str = r#""docker": {"state": "ready", "finished_at": "2026-10-16T00:00:00Z"}, "zfs": {"state": "off", "finished_at": "2026-10-16T00:00:00Z"}"#;
    let fixture = fixture("state-shapes");
    let paths = InstallPaths::at(fixture.path());
    fs::create_dir_all(prepare_dir(&paths)).unwrap();
    for text in [
        format!("{{{STEPS}}}"),
        format!("{{{STEPS}, \"added_packages\": [], \"zfs_build\": {{\"route\": \"rpm\"}}}}"),
        "{}".to_owned(),
        String::new(),
    ] {
        fs::write(state_path(&paths), &text).unwrap();
        assert_eq!(load(&paths), Fact::Known(PrepState::default()), "{text}");
    }
    fs::remove_file(state_path(&paths)).unwrap();
    assert_eq!(load(&paths), Fact::Known(PrepState::default()));

    fs::write(
        state_path(&paths),
        format!("{{{STEPS}, \"added_packages\": [\"dkms\"], \"added_contrib_source\": true}}"),
    )
    .unwrap();
    let Fact::Known(loaded) = load(&paths) else {
        panic!("the record reads");
    };
    assert_eq!(loaded.added_packages, ["dkms"]);
    assert!(loaded.added_contrib_source);
    assert_eq!(loaded.docker.outcome(), Some(&DockerOutcome::Ready));
}

/// A state file that can't be read at all is no record, not an empty one: starting from nothing
/// would forget the packages and the build it holds. Each caller says what it does without it.
#[tokio::test]
async fn a_state_file_that_cannot_be_read_stops_the_runs_that_would_overwrite_it() {
    let fixture = fixture("state-unreadable");
    let paths = InstallPaths::at(fixture.path());
    fs::create_dir_all(state_path(&paths)).unwrap();
    assert!(matches!(load(&paths), Fact::Unknown(_)));

    let ran = Cell::new(false);
    let refused = prepare_at(&paths, true, async || {
        ran.set(true);
        Ok(())
    })
    .await
    .unwrap_err();
    assert!(!ran.get());
    assert!(
        matches!(&refused, Error::Refused { stage, .. } if stage == "read the host preparation state"),
        "{refused:?}"
    );

    let refused = discard_at(&paths).unwrap_err();
    assert!(
        matches!(&refused, Error::Refused { stage, message }
            if stage == "discard the ZFS build"
                && message.starts_with("couldn't read the host preparation state, so nothing was removed: ")),
        "{refused:?}"
    );

    take_over_preparation(&paths, PackageManager::Apt);
    assert!(state_path(&paths).is_dir());
}

/// The host questions the build steps ask, answered by fake commands: a command that can't run,
/// or answers in a way the question doesn't allow, is `Unknown`, not a no.
#[test]
fn a_host_query_that_cannot_answer_is_unknown_rather_than_no() {
    const CASE: &str = "PLOYZ_PREPARE_QUERY_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let known = |answer| Fact::Known(answer);
        assert_eq!(deb_installed("kept"), known(true));
        assert_eq!(deb_installed("removed"), known(false));
        assert_eq!(deb_installed("unheard-of"), known(false));
        assert!(
            matches!(deb_installed("broken"), Fact::Unknown(cause) if cause.contains("exit status: 2"))
        );
        assert!(
            matches!(deb_installed("odd"), Fact::Unknown(cause) if cause.contains("\"weird\""))
        );
        assert_eq!(rpm_provided("present"), known(true));
        assert_eq!(rpm_provided("absent"), known(false));
        let dkms = DkmsStatus::read(None, None);
        assert!(dkms.registered() && dkms.built_or_installed() && !dkms.installed());
        fs::write(contract_root().join("child-completed"), name).unwrap();
        return;
    }

    let fixture = host(
        "query-facts",
        DEBIAN_12,
        &[
            (
                "dpkg-query",
                "case \"$3\" in kept) printf 'install ok installed' ;; removed) printf 'deinstall ok config-files' ;; broken) exit 2 ;; odd) printf weird ;; *) exit 1 ;; esac",
            ),
            ("rpm", "case \"$3\" in present) exit 0 ;; *) exit 1 ;; esac"),
            ("dkms", "echo 'zfs/2.1.11, 6.1.0, x86_64: built'"),
        ],
    );
    run_contract_child_with_environment(
        "installer::prepare::tests::a_host_query_that_cannot_answer_is_unknown_rather_than_no",
        fixture.path(),
        OsString::from(CASE),
        OsString::from("query-facts"),
        "query-facts",
        [],
    );
}

#[test]
fn a_host_query_whose_command_cannot_start_is_unknown() {
    const CASE: &str = "PLOYZ_PREPARE_MISSING_QUERY_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        assert!(
            matches!(deb_installed("any"), Fact::Unknown(cause) if cause.contains("couldn't run"))
        );
        assert!(
            matches!(rpm_provided("any"), Fact::Unknown(cause) if cause.contains("couldn't run"))
        );
        assert!(
            matches!(PackageManager::Dnf.zfs_dkms_installed(), Fact::Unknown(cause) if cause.contains("couldn't run"))
        );
        assert!(!DkmsStatus::read(None, None).registered());
        fs::write(contract_root().join("child-completed"), name).unwrap();
        return;
    }

    let fixture = host("query-missing", DEBIAN_12, &[]);
    run_contract_child_with_environment(
        "installer::prepare::tests::a_host_query_whose_command_cannot_start_is_unknown",
        fixture.path(),
        OsString::from(CASE),
        OsString::from("query-missing"),
        "query-missing",
        [],
    );
}

/// Whether `zfsutils-linux` is installed decides whether an Ubuntu download is a package's; a
/// dpkg that can't say leaves the download where it is.
#[test]
fn discard_keeps_an_ubuntu_download_when_dpkg_cannot_say_who_owns_it() {
    const CASE: &str = "PLOYZ_PREPARE_UBUNTU_OWNER_UNKNOWN_CONTRACT";
    if let Ok(name) = env::var(CASE) {
        let root = contract_root();
        let paths = InstallPaths::at(&root);
        fs::create_dir_all(prepare_dir(&paths)).unwrap();
        seed(
            &paths,
            &PrepState {
                zfs_build: Some(ZfsBuild::Ubuntu {
                    downloaded: vec!["zfsutils-linux".into()],
                }),
                ..PrepState::default()
            },
        );
        let refused = discard_at(&paths).unwrap_err();
        assert!(
            matches!(&refused, Error::Refused { stage, message }
                if stage == "discard the ZFS build"
                    && message.starts_with("couldn't tell whether a package owns it, so it stays: ")),
            "{refused:?}"
        );
        assert!(read_state(&root).zfs_build.is_some());
        fs::write(root.join("child-completed"), name).unwrap();
        return;
    }

    let fixture = host(
        "ubuntu-owner-unknown",
        UBUNTU_24,
        &[("dpkg-query", "exit 2")],
    );
    run_contract_child_with_environment(
        "installer::prepare::tests::discard_keeps_an_ubuntu_download_when_dpkg_cannot_say_who_owns_it",
        fixture.path(),
        OsString::from(CASE),
        OsString::from("ubuntu-owner-unknown"),
        "ubuntu-owner-unknown",
        [],
    );
}

fn finished_earlier<O>(outcome: O) -> PrepStep<O> {
    PrepStep::Finished {
        started_at: Some("2026-10-16T00:00:00Z".into()),
        finished_at: "2026-10-16T00:01:00Z".into(),
        outcome,
    }
}

/// A run starts its steps over but keeps what an earlier run added, and writes each step as it
/// begins and as it finishes.
#[tokio::test]
async fn a_run_keeps_what_the_last_one_added_and_saves_each_step_as_it_goes() {
    let fixture = fixture("run-keeps");
    let root = fixture.path();
    let paths = InstallPaths::at(root);
    fs::create_dir_all(prepare_dir(&paths)).unwrap();
    let earlier = PrepState {
        docker: finished_earlier(DockerOutcome::Ready),
        zfs: finished_earlier(ZfsOutcome::Ready),
        added_packages: vec!["dkms".into()],
        zfs_build: Some(ZfsBuild::Ubuntu {
            downloaded: vec!["zfsutils-linux".into()],
        }),
        added_contrib_source: true,
        interrupted: vec!["zfs".into()],
    };
    seed(&paths, &earlier);
    let seen = Cell::new(false);
    prepare_at(&paths, true, async || {
        let during = read_state(root);
        assert!(matches!(during.docker, PrepStep::Running { .. }));
        assert_eq!(during.zfs, PrepStep::NotStarted);
        assert_eq!(during.added_packages, ["dkms"]);
        assert!(during.zfs_build.is_some());
        assert!(during.added_contrib_source);
        assert!(during.interrupted.is_empty());
        seen.set(true);
        Ok(())
    })
    .await
    .unwrap();
    assert!(seen.get());
    let after = read_state(root);
    assert_eq!(after.docker.outcome(), Some(&DockerOutcome::Ready));
    assert_eq!(after.zfs.outcome(), Some(&ZfsOutcome::Off));
    assert_eq!(after.added_packages, ["dkms"]);
    assert!(after.zfs_build.is_some());
    assert!(after.added_contrib_source);
}

/// Taking over after packages installed ZFS keeps no record of what preparation added, and the
/// steps stay as the run left them.
#[test]
fn taking_over_records_nothing_added_and_leaves_the_steps() {
    let fixture = fixture("take-over");
    let root = fixture.path();
    let paths = InstallPaths::at(root);
    fs::create_dir_all(prepare_dir(&paths)).unwrap();
    let state = PrepState {
        docker: PrepStep::Finished {
            started_at: None,
            finished_at: "2026-10-16T00:01:00Z".into(),
            outcome: DockerOutcome::Ready,
        },
        added_packages: vec!["dkms".into()],
        added_contrib_source: true,
        ..PrepState::default()
    };
    seed(&paths, &state);
    take_over_preparation(&paths, PackageManager::Apt);
    let after = read_state(root);
    assert_eq!(after.docker.outcome(), Some(&DockerOutcome::Ready));
    assert!(after.added_packages.is_empty());
    assert!(!after.added_contrib_source);
    assert_eq!(after.zfs_build, None);
}
