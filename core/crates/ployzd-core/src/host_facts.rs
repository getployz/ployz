//! What this host reports about itself: the runtime facts in the Machine record, the filesystem
//! under the store, the Machine Pool `zpool list` shows, and how long a synced write takes.

use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    os::unix::fs::{FileExt, OpenOptionsExt},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime},
};

use ployz_core::{MachineId, MachineLayout, MachineRuntime, MachineStorageObservation};

use crate::machine_pool::{self, DevicePoolFiles};

/// The one-time migration pins these facts for the lifetime of the pilot.
#[must_use]
pub fn advertised(capability: &str) -> bool {
    !matches!(
        capability,
        ployz_core::ENROLL_MACHINE_CAPABILITY
            | ployz_core::ENROLL_FOR_RECOVERY_CAPABILITY
            | ployz_core::APPROVE_JOIN_CAPABILITY
            | ployz_core::CONFIRM_JOIN_CAPABILITY
            | ployz_core::REGISTER_MACHINE_CAPABILITY
            | ployz_core::LEAVE_MACHINE_CAPABILITY
            | ployz_core::FORGET_MACHINE_CAPABILITY
            | ployz_core::REQUEST_MACHINE_UPGRADE_CAPABILITY
            | ployz_core::GENERATE_SEALING_KEY_CAPABILITY
            | ployz_core::INSTALL_SEALING_KEY_CAPABILITY
            | ployz_core::SHARE_SEALING_KEY_CAPABILITY
            | ployz_core::RECOVER_SEALING_KEY_CAPABILITY
            | ployz_core::RECOVER_WITH_COPY_CAPABILITY
            | ployz_core::SET_BACKUP_BUCKET_CAPABILITY
            | ployz_core::KEEP_KEY_COPY_CAPABILITY
    )
}

#[must_use]
pub fn installed_capabilities() -> std::collections::BTreeSet<String> {
    let mut served = ployz_core::served_capabilities();
    served.retain(|name| advertised(name));
    served
}

const DOCKER_VERSION_TIMEOUT: Duration = Duration::from_secs(2);
pub(crate) const STORAGE_OBSERVATION_TIMEOUT: Duration = Duration::from_secs(2);

/// [`local_runtime_blocking`] on a blocking thread, so a hung `docker` stalls no async worker.
///
/// # Panics
///
/// Resumes a panic of the probe.
pub async fn local_runtime(data_dir: &Path) -> MachineRuntime {
    let data_dir = data_dir.to_owned();
    tokio::task::spawn_blocking(move || local_runtime_blocking(&data_dir))
        .await
        .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
}

/// What this host reports about itself for the Machine record, read on the calling thread.
///
/// It runs `docker version`, bounded by [`DOCKER_VERSION_TIMEOUT`], so a caller on an async
/// worker uses [`local_runtime`].
#[must_use]
pub fn local_runtime_blocking(data_dir: &Path) -> MachineRuntime {
    let store_filesystem = store_filesystem(data_dir);
    MachineRuntime {
        daemon_version: env!("CARGO_PKG_VERSION").into(),
        docker_version: docker_version(Path::new("docker"), DOCKER_VERSION_TIMEOUT),
        hostname: read_trimmed("/etc/hostname"),
        // Kernel architecture preserves distinctions lost by Rust's ARCH,
        // including ppc64/ppc64le and ARM generations.
        architecture: nix::sys::utsname::uname()
            .map(|system| system.machine().to_string_lossy().into_owned())
            .unwrap_or_else(|_| std::env::consts::ARCH.into()),
        os_pretty_name: fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|contents| {
                contents.lines().find_map(|line| {
                    line.strip_prefix("PRETTY_NAME=")
                        .map(|value| value.trim_matches('"').to_owned())
                })
            })
            .unwrap_or_default(),
        kernel_version: read_trimmed("/proc/sys/kernel/osrelease"),
        memory_total_bytes: crate::host_capacity::memory_capacity()
            .ok()
            .map(|(total, _)| total),
        building: None,
        legacy_running_builds: 0,
        sealing: None,
        // The catalog syncs each commit. On tmpfs a sync reaches only memory.
        store_syncs_commits: store_filesystem.as_deref().map(|name| name != "tmpfs"),
        store_filesystem,
        capabilities: installed_capabilities(),
        device_enforcement: None,
        management_identity: None,
        leaving: false,
        storage: None,
        docker_disk_flags: None,
        legacy_docker_disk: None,
        health: None,
        host_posture: None,
    }
}

/// How long writing 4 KiB to `path` and syncing its data took.
pub(crate) fn time_one_sync(path: &Path) -> io::Result<Duration> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    // Changing bytes, so no filesystem skips or compresses the write away.
    let mut block = [0_u8; 4096];
    let mut state = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(1, |elapsed| elapsed.as_nanos() as u64 | 1);
    for byte in &mut block {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = state as u8;
    }
    let started = Instant::now();
    file.write_all_at(&block, 0)?;
    file.sync_data()?;
    Ok(started.elapsed())
}

fn store_filesystem(data_dir: &Path) -> Option<String> {
    let store = data_dir.join("mesh/live");
    let stat = match rustix::fs::statfs(&store) {
        Err(rustix::io::Errno::NOENT) => rustix::fs::statfs(data_dir),
        stat => stat,
    };
    // Filesystem magic numbers are 32 bits; f_type's width and sign vary by target.
    stat.ok().map(|stat| filesystem_name(stat.f_type as u32))
}

fn filesystem_name(magic: u32) -> String {
    match magic {
        0x2fc1_2fc1 => "zfs".into(),
        0x9123_683e => "btrfs".into(),
        0x0102_1994 => "tmpfs".into(),
        0x794c_7630 => "overlay".into(),
        0xef53 => "ext4".into(),
        0x5846_5342 => "xfs".into(),
        other => format!("{other:#010x}"),
    }
}

pub(crate) async fn local_storage(
    program: &Path,
    timeout: Duration,
) -> Option<MachineStorageObservation> {
    local_storage_at(
        program,
        timeout,
        &DevicePoolFiles::new(MachineLayout::production().machine_pool_file()),
        Path::new(crate::dataset_layout::MOUNT_ROOT),
    )
    .await
}

async fn local_storage_at(
    program: &Path,
    timeout: Duration,
    files: &DevicePoolFiles,
    volume_root: &Path,
) -> Option<MachineStorageObservation> {
    match listed_pools(program, timeout).await {
        Some(Ok(output)) if output.status.success() => {
            let output = String::from_utf8(output.stdout).ok()?;
            match machine_pool::one_usable(&output) {
                Ok(Some(pool)) => Some(MachineStorageObservation::Pool {
                    size_bytes: pool.size_bytes(),
                    used_bytes: pool.used_bytes(),
                    free_bytes: pool.free_bytes(),
                }),
                Ok(None) => (!files.has_held_a_pool(volume_root).ok()?)
                    .then_some(MachineStorageObservation::Ready),
                Err(_) => None,
            }
        }
        Some(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            Some(MachineStorageObservation::Stateless)
        }
        Some(Ok(_) | Err(_)) | None => None,
    }
}

pub(crate) async fn held_pool_gone(program: &Path, timeout: Duration) -> bool {
    held_pool_gone_at(
        program,
        timeout,
        &DevicePoolFiles::new(MachineLayout::production().machine_pool_file()),
        Path::new(crate::dataset_layout::MOUNT_ROOT),
    )
    .await
}

async fn held_pool_gone_at(
    program: &Path,
    timeout: Duration,
    files: &DevicePoolFiles,
    volume_root: &Path,
) -> bool {
    let judged = async {
        let listed = zpool(program, &machine_pool::ZPOOL_LIST).await?;
        if !matches!(machine_pool::one_usable(&listed), Ok(None))
            || !files.has_held_a_pool(volume_root).ok()?
        {
            return Some(false);
        }
        if files.marker().try_exists().ok()? {
            let exported = zpool(program, &["import"]).await?;
            let names = machine_pool::importable_names(&exported).ok()?;
            return Some(!names.contains(&machine_pool::DEVICE_BACKED_POOL_NAME));
        }
        Some(!files.backing().try_exists().ok()?)
    };
    matches!(tokio::time::timeout(timeout, judged).await, Ok(Some(true)))
}

async fn zpool(program: &Path, args: &[&str]) -> Option<String> {
    #[expect(
        clippy::disallowed_methods,
        reason = "held_pool_gone's timeout, STORAGE_OBSERVATION_TIMEOUT in production, and kill_on_drop past it"
    )]
    let mut command = tokio::process::Command::new(program);
    command.args(args).kill_on_drop(true);
    let output = command.output().await.ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
}

async fn listed_pools(
    program: &Path,
    timeout: Duration,
) -> Option<io::Result<std::process::Output>> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the caller's timeout, STORAGE_OBSERVATION_TIMEOUT in production, and kill_on_drop past it"
    )]
    let mut command = tokio::process::Command::new(program);
    command.args(machine_pool::ZPOOL_LIST).kill_on_drop(true);
    tokio::time::timeout(timeout, command.output()).await.ok()
}

fn docker_version(program: &Path, timeout: Duration) -> String {
    let output_path =
        std::env::temp_dir().join(format!(".ployzd-docker-version-{}", MachineId::random()));
    let Ok(mut output) = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&output_path)
    else {
        return String::new();
    };

    let version = (|| {
        let stdout = output.try_clone().ok()?;
        #[expect(
            clippy::disallowed_methods,
            reason = "the try_wait loop kills docker version once its timeout passes"
        )]
        let mut child = Command::new(program)
            .args(["version", "--format", "{{.Server.Version}}"])
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(None) | Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        if !status.success() {
            return None;
        }
        output.seek(SeekFrom::Start(0)).ok()?;
        let mut version = String::new();
        output.read_to_string(&mut version).ok()?;
        Some(version.trim().to_owned())
    })()
    .unwrap_or_default();

    drop(output);
    let _ = fs::remove_file(output_path);
    version
}

fn read_trimmed(path: &str) -> String {
    fs::read_to_string(path)
        .map(|value| value.trim().to_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn filesystem_names_cover_the_ones_that_refuse_synchronous_writes() {
        assert_eq!(filesystem_name(0x2fc1_2fc1), "zfs");
        assert_eq!(filesystem_name(0x9123_683e), "btrfs");
        assert_eq!(filesystem_name(0x0102_1994), "tmpfs");
        assert_eq!(filesystem_name(0x794c_7630), "overlay");
        assert_eq!(filesystem_name(0xef53), "ext4");
        assert_eq!(filesystem_name(0x5846_5342), "xfs");
        assert_eq!(filesystem_name(0x1234_abcd), "0x1234abcd");
        assert_eq!(filesystem_name(0x6969), "0x00006969");
    }

    #[test]
    fn store_filesystem_is_named_before_and_after_the_store_exists() {
        let root = tempfile::tempdir().unwrap();
        let expected = filesystem_name(rustix::fs::statfs(root.path()).unwrap().f_type as u32);
        assert_eq!(store_filesystem(root.path()), Some(expected.clone()));
        fs::create_dir(root.path().join("corrosion")).unwrap();
        assert_eq!(store_filesystem(root.path()), Some(expected));
        assert_eq!(store_filesystem(&root.path().join("missing")), None);
    }

    #[tokio::test]
    async fn current_zpool_evidence_distinguishes_states_and_is_not_persisted() {
        let root = std::env::temp_dir().join(format!(
            "ployzd-storage-observation-{}",
            ployz_core::MachineId::random()
        ));
        fs::create_dir_all(&root).unwrap();
        let program = root.join("zpool");
        let files = DevicePoolFiles::new(root.join("machine-pool"));
        let volume_root = root.join("volumes");

        assert_eq!(
            local_storage_at(&program, Duration::from_secs(1), &files, &volume_root).await,
            Some(MachineStorageObservation::Stateless)
        );

        for (script, expected) in [
            ("#!/bin/sh\nexit 1\n", None),
            (
                "#!/bin/sh\nprintf 'tank\\t2147483648\\t1932735283\\t214748365\\tONLINE\\toff\\n'\n",
                Some(MachineStorageObservation::Pool {
                    size_bytes: std::num::NonZeroU64::new(2_147_483_648).unwrap(),
                    used_bytes: 1_932_735_283,
                    free_bytes: 214_748_365,
                }),
            ),
            (
                "#!/bin/sh\nprintf 'tank\\t4294967296\\t3865470566\\t429496730\\tONLINE\\toff\\n'\n",
                Some(MachineStorageObservation::Pool {
                    size_bytes: std::num::NonZeroU64::new(4_294_967_296).unwrap(),
                    used_bytes: 3_865_470_566,
                    free_bytes: 429_496_730,
                }),
            ),
            (
                "#!/bin/sh\nexit 0\n",
                Some(MachineStorageObservation::Ready),
            ),
            (
                "#!/bin/sh\nprintf 'tank\\t2147483648\\t0\\t2147483648\\tONLINE\\ton\\n'\n",
                None,
            ),
            (
                "#!/bin/sh\nprintf 'tank\\t2147483648\\t0\\t2147483648\\tFAULTED\\toff\\n'\n",
                None,
            ),
            (
                "#!/bin/sh\nprintf 'alpha\\t2147483648\\t0\\t2147483648\\tONLINE\\toff\\nbeta\\t2147483648\\t0\\t2147483648\\tDEGRADED\\toff\\n'\n",
                None,
            ),
        ] {
            fs::write(&program, script).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(
                local_storage_at(&program, Duration::from_secs(1), &files, &volume_root).await,
                expected
            );
        }

        fs::write(&program, "#!/bin/sh\nwhile :; do :; done\n").unwrap();
        assert_eq!(
            local_storage_at(&program, Duration::from_millis(10), &files, &volume_root).await,
            None
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn no_imported_pool_is_unknown_if_the_machine_has_held_one() {
        let root = tempfile::tempdir().unwrap();
        let program = root.path().join("zpool");
        let files = DevicePoolFiles::new(root.path().join("machine-pool"));
        let volume_root = root.path().join("volumes");
        fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();

        for record in [files.marker(), files.backing()] {
            fs::write(record, "").unwrap();
            assert_eq!(
                local_storage_at(&program, Duration::from_secs(1), &files, &volume_root).await,
                None
            );
            fs::remove_file(record).unwrap();
        }

        fs::create_dir(&volume_root).unwrap();
        assert_eq!(
            local_storage_at(&program, Duration::from_secs(1), &files, &volume_root).await,
            None
        );
    }

    #[tokio::test]
    async fn a_held_pool_is_gone_only_when_zpool_lists_none_and_nothing_could_import_it() {
        let root = tempfile::tempdir().unwrap();
        let program = root.path().join("zpool");
        let files = DevicePoolFiles::new(root.path().join("machine-pool"));
        let volume_root = root.path().join("volumes");
        let missing = || held_pool_gone_at(&program, Duration::from_secs(1), &files, &volume_root);
        fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();

        assert!(!missing().await);
        fs::create_dir(&volume_root).unwrap();
        assert!(missing().await);
        fs::write(files.backing(), "").unwrap();
        assert!(
            !missing().await,
            "an exported Pool whose disk is there imports again"
        );
        fs::remove_file(files.backing()).unwrap();

        fs::write(files.marker(), "").unwrap();
        assert!(missing().await, "a device Pool no scan finds is gone");
        fs::write(
            &program,
            "#!/bin/sh\n[ \"$1\" = import ] && printf '   pool: ployz-device\\n'\nexit 0\n",
        )
        .unwrap();
        assert!(
            !missing().await,
            "a device Pool whose disk is attached imports again"
        );
        fs::remove_file(files.marker()).unwrap();

        fs::write(
            &program,
            "#!/bin/sh\nprintf 'tank\\t2147483648\\t0\\t2147483648\\tONLINE\\toff\\n'\n",
        )
        .unwrap();
        assert!(!missing().await);

        fs::write(&program, "#!/bin/sh\nwhile :; do :; done\n").unwrap();
        let started = std::time::Instant::now();
        assert!(
            !held_pool_gone_at(&program, Duration::from_millis(10), &files, &volume_root).await
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn docker_runtime_probe_is_bounded() {
        let root = std::env::temp_dir().join(format!(
            "ployzd-docker-version-{}",
            ployz_core::MachineId::random()
        ));
        fs::create_dir_all(&root).unwrap();
        let program = root.join("docker");
        fs::write(&program, "#!/bin/sh\nexec sleep 30\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();

        let started = Instant::now();
        let version = docker_version(&program, Duration::from_millis(25));
        let elapsed = started.elapsed();
        fs::remove_dir_all(root).unwrap();

        assert!(version.is_empty());
        assert!(elapsed < Duration::from_secs(1), "probe took {elapsed:?}");
    }
}
