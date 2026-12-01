//! Bounded local installation of a Ployz Machine release.

mod assess;
mod compensation;
mod host;
mod images;
mod os_release;
mod packages;
mod prepare;
mod release;
mod storage;
#[cfg(test)]
mod test_support;
pub mod upgrade;
mod zfs_route;

pub use self::host::write_units;
pub use self::prepare::{discard_zfs_build, prepare};

use std::{
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

use ployz_core::{
    MachineLayout, MachineRelease, MachineUpgradeStage, MachineVersion, StoragePreparation,
    probe_document::ProbeDocument,
};
use thiserror::Error;

use crate::{machine_pool::DevicePoolFiles, mutation, units::Unit};

use self::{
    assess::{assess, read_facts},
    host::{
        activate_units, create_user_and_directories, install_docker, install_prerequisites,
        install_units, verify_docker, verify_running_daemon, verify_software_prerequisites,
    },
    release::{ReleaseSource, install_binaries, installed_release, resolve_release},
    storage::prepare_storage,
};

const PLOYZ_USER: &str = "ployz";
const DEFAULT_BIN_DIR: &str = "/usr/local/bin";
const DEFAULT_SYSTEMD_DIR: &str = "/etc/systemd/system";
/// Mutually exclusive host work for one Machine installation attempt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstallMode {
    /// Write the release and units without starting systemd or preparing the host.
    InstallationOnly,
    /// Replace the daemon only after confirming the Machine is already prepared.
    SoftwareOnly,
    /// Prepare the host and optionally configure its requested storage.
    PrepareHost {
        /// Explicit storage preparation for a fresh Machine.
        storage: StoragePreparation,
        /// Existing operator to add to the Ployz service group during host preparation.
        group_user: Option<String>,
    },
}

/// Choices for one local Machine installation attempt.
#[derive(Clone, Debug)]
pub struct InstallRequest {
    /// A fixed version or a channel resolved once before host mutation.
    pub release: MachineRelease,
    /// Installation-only, software-only replacement, or full host preparation.
    pub mode: InstallMode,
}

/// What installation directly observed after activation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Readiness {
    /// Files and unit definitions were installed, but systemd was deliberately not contacted.
    InstallationOnly,
    /// systemd reported the daemon active and its process is the verified target executable.
    Running,
}

/// The bounded outcome of one local installation attempt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallOutcome {
    /// Exact release selected before host mutation.
    pub target: String,
    /// Readiness observed before the command returned.
    pub readiness: Readiness,
}

/// Installation failures name the first stage that did not complete.
#[derive(Debug, Error)]
pub enum Error {
    #[error("run this command with sudo")]
    NotRoot,
    #[error("another Ployz installation is active")]
    Busy,
    #[error("invalid Ployz release version '{value}'; expected X.Y.Z or X.Y.Z-beta.N")]
    InvalidVersion { value: String },
    #[error("Ployz Machine must be Linux")]
    UnsupportedOs,
    #[error("unsupported architecture: {0}")]
    UnsupportedArchitecture(String),
    #[error("Ployz requires systemd")]
    SystemdRequired,
    #[error("{0}")]
    NonstandardPaths(String),
    #[error("release selection: {0}")]
    ReleaseSelection(String),
    #[error("artifact verification: {0}")]
    Verification(String),
    #[error("artifact verification")]
    Signature(#[source] ployz_core::ReleaseSignatureError),
    #[error("Release {0} is not signed, and Ployz installs only signed releases.")]
    Unsigned(MachineVersion),
    /// A host command ran and failed, or a step failed with a message for the user.
    #[error("{stage}: {message}")]
    Command { stage: String, message: String },
    /// The installer declined to act at `stage`, worded for the user.
    #[error("{stage}: {message}")]
    Refused { stage: String, message: String },
    /// A host command could not be started at all.
    #[error("start host command")]
    Spawn {
        #[source]
        source: io::Error,
    },
    #[error("{stage}")]
    Io {
        stage: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("reconcile previous Machine upgrade")]
    UpgradeReconciliation(#[source] Box<upgrade::Error>),
}

/// The waits the installer bounds itself with. `Default` is production's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Pacing {
    /// How long a ready daemon must keep running before an Upgrade succeeds.
    pub(super) soak: Duration,
    /// How long a daemon's `version` command may run.
    pub(super) version_command_timeout: Duration,
}

impl Default for Pacing {
    fn default() -> Self {
        Self {
            soak: Duration::from_secs(30),
            version_command_timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct InstallPaths {
    pub(super) pacing: Pacing,
    pub(super) layout: MachineLayout,
    pub(super) bin_dir: PathBuf,
    pub(super) systemd_dir: PathBuf,
    pub(super) docker_config: PathBuf,
    /// man-db rebuilds its database after a package install only while this file exists.
    pub(super) man_db_auto_update: PathBuf,
    pub(super) modprobe_dir: PathBuf,
    pub(super) modules_load_dir: PathBuf,
    pub(super) yum_repos_dir: PathBuf,
    pub(super) os_release: PathBuf,
    pub(super) secure_boot: PathBuf,
    pub(super) apt_dir: PathBuf,
    /// Where running processes are inspected, so readiness can prove which executable runs.
    pub(super) proc_dir: PathBuf,
    /// Present only while the ZFS kernel module is loaded.
    pub(super) zfs_module: PathBuf,
    pub(super) device_pool: DevicePoolFiles,
    pub(super) usr_src: PathBuf,
    /// Where builds and downloads are staged before they are installed.
    pub(super) staging_dir: PathBuf,
    /// Where the kernel lists block devices and how partitions belong to disks.
    pub(super) sys_class_block: PathBuf,
}

impl InstallPaths {
    /// The production Machine, with the data and run directories spelled as the caller was handed them.
    fn system(data_dir: impl Into<PathBuf>, run_dir: impl Into<PathBuf>) -> Self {
        Self {
            pacing: Pacing::default(),
            bin_dir: PathBuf::from(DEFAULT_BIN_DIR),
            systemd_dir: PathBuf::from(DEFAULT_SYSTEMD_DIR),
            layout: MachineLayout::production_in(run_dir, data_dir),
            docker_config: PathBuf::from("/etc/docker/daemon.json"),
            man_db_auto_update: PathBuf::from("/var/lib/man-db/auto-update"),
            modprobe_dir: PathBuf::from("/etc/modprobe.d"),
            modules_load_dir: PathBuf::from("/etc/modules-load.d"),
            yum_repos_dir: PathBuf::from("/etc/yum.repos.d"),
            os_release: PathBuf::from("/etc/os-release"),
            secure_boot: PathBuf::from(
                "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c",
            ),
            apt_dir: PathBuf::from("/etc/apt"),
            proc_dir: PathBuf::from("/proc"),
            zfs_module: PathBuf::from("/sys/module/zfs"),
            device_pool: DevicePoolFiles::new(MachineLayout::production().machine_pool_file()),
            usr_src: PathBuf::from("/usr/src"),
            staging_dir: PathBuf::from("/var/tmp"),
            sys_class_block: PathBuf::from("/sys/class/block"),
        }
    }

    fn production() -> Self {
        let layout = MachineLayout::production();
        Self::system(layout.data_dir(), layout.run_dir())
    }

    /// The Machine API socket the installed daemon serves.
    fn socket(&self) -> PathBuf {
        self.layout.socket()
    }

    /// The installed daemon executable.
    fn daemon(&self) -> PathBuf {
        self.bin_dir.join("ployzd")
    }

    #[cfg(test)]
    fn at(root: &Path) -> Self {
        Self {
            pacing: test_support::quick_pacing(),
            layout: MachineLayout::new(root.join("run"), root.join("data"), root.join("etc")),
            bin_dir: root.join("bin"),
            systemd_dir: root.join("systemd"),
            docker_config: root.join("docker/daemon.json"),
            man_db_auto_update: root.join("man-db/auto-update"),
            modprobe_dir: root.join("modprobe"),
            modules_load_dir: root.join("modules-load"),
            yum_repos_dir: root.join("yum.repos.d"),
            os_release: root.join("os-release"),
            secure_boot: root.join("efivars/SecureBoot"),
            apt_dir: root.join("apt"),
            proc_dir: root.join("proc"),
            zfs_module: root.join("sys/module/zfs"),
            device_pool: DevicePoolFiles::new(root.join("machine-pool")),
            usr_src: root.join("usr/src"),
            staging_dir: root.join("var/tmp"),
            sys_class_block: root.join("sys/class/block"),
        }
    }
}

pub(crate) fn require_standard_machine_paths(data_dir: &Path, socket: &Path) -> Result<(), String> {
    let standard = MachineLayout::production();
    if data_dir == standard.data_dir() && socket == standard.socket() {
        return Ok(());
    }
    Err(format!(
        "system installation requires --data-dir {} and --socket {}; received --data-dir {} and --socket {}",
        standard.data_dir().display(),
        standard.socket().display(),
        data_dir.display(),
        socket.display()
    ))
}

/// Install into global host locations for the standard Machine data and socket paths, from the
/// release staged in `release_dir` when there is one, or else from Ployz's published releases.
///
/// # Errors
///
/// Returns the observed first failed installation stage.
pub async fn install(
    request: InstallRequest,
    release_dir: Option<PathBuf>,
    data_dir: impl Into<PathBuf>,
    socket: impl Into<PathBuf>,
) -> Result<InstallOutcome, Error> {
    let data_dir = data_dir.into();
    let socket = socket.into();
    require_standard_machine_paths(&data_dir, &socket).map_err(Error::NonstandardPaths)?;
    install_at(
        &release_dir.map_or(ReleaseSource::Published, ReleaseSource::Local),
        request,
        InstallPaths::system(data_dir, MachineLayout::production().run_dir()),
    )
    .await
}

/// What this host is and what Ployz can do on it, as `{ facts, assessment }` JSON. Reads only.
///
/// # Errors
///
/// Fails without root, or where a fact the installer depends on can't be read.
pub fn probe() -> Result<String, Error> {
    require_root()?;
    let facts = read_facts(&InstallPaths::production())?;
    let assessment = assess(&facts);
    assess::probe_json(&ProbeDocument { facts, assessment })
}

async fn install_at(
    source: &ReleaseSource,
    request: InstallRequest,
    paths: InstallPaths,
) -> Result<InstallOutcome, Error> {
    require_root()?;
    let admission = mutation::MutationGate::new(paths.layout.run_dir(), paths.layout.data_dir());
    let lock = admission.try_installation().map_err(map_admission_error)?;
    upgrade::reconcile_for_install(&admission, paths.layout.data_dir())
        .await
        .map_err(map_upgrade_reconciliation)?;
    install_locked(source, request, &paths, &lock, |_| Ok(())).await
}

async fn install_locked(
    source: &ReleaseSource,
    request: InstallRequest,
    paths: &InstallPaths,
    _lock: &mutation::InstallationGuard,
    mut progress: impl FnMut(MachineUpgradeStage) -> Result<(), Error>,
) -> Result<InstallOutcome, Error> {
    let installation_only = matches!(request.mode, InstallMode::InstallationOnly);
    verify_system(installation_only)?;
    let installed = installed_release(paths).await?;
    let target = resolve_release(&request.release, source, installed.as_ref()).await?;

    progress(MachineUpgradeStage::Preparing)?;
    let mut first_images = None;
    match &request.mode {
        InstallMode::InstallationOnly => {}
        InstallMode::SoftwareOnly => verify_software_prerequisites(paths)?,
        InstallMode::PrepareHost {
            storage,
            group_user,
        } => {
            // Before the ZFS build or any change: Ployz can't use every Docker it would retain.
            let started = Instant::now();
            assess::verify_disk()?;
            verify_docker()?;
            finished("Checked the disk and Docker", started);
            first_images = images::FirstImages::start();
            prepare_storage(storage, paths)?;
            let started = Instant::now();
            install_prerequisites()?;
            let inherited_group = sudo_user();
            create_user_and_directories(
                group_user.as_deref().or(inherited_group.as_deref()),
                paths,
            )?;
            finished("Created the ployz user and directories", started);
        }
    }

    let downgrade = installed
        .as_ref()
        .is_some_and(|installed| target < *installed);
    // Only a running downgrade takes the live fence out, once the older release is up. Staged,
    // that release would start later under a fence it doesn't know, so it goes ahead only
    // once iptables shows no fence.
    if downgrade && installation_only {
        let refused = |why: String| Error::Refused {
            stage: "stage an older release".into(),
            message: format!(
                "{why}, and Ployz {target} may not know it, which would drop its Containers' traffic. Run the downgrade without --install-only, which takes the fence out once {target} is running"
            ),
        };
        match crate::network::fence_active() {
            Ok(false) => {}
            Ok(true) => {
                return Err(refused(
                    "this Server's container network fence is in place".into(),
                ));
            }
            Err(error) => {
                return Err(refused(format!(
                    "Ployz can't tell whether this Server's container network fence is in place ({})",
                    ployz_core::error_chain::inline(&error),
                )));
            }
        }
    }
    let mut restart_required = !paths.systemd_dir.join(Unit::Ployz.name()).is_file();
    restart_required |=
        install_binaries(source, paths, installed.as_ref(), &target, &mut progress).await?;
    // An older release may not know the fence, and would keep Docker waiting on a unit it
    // doesn't write. Its own units go in after, so one that knows the fence writes it back.
    if downgrade {
        host::remove_fence_files(&paths.systemd_dir, paths.layout.data_dir())?;
    }
    let started = Instant::now();
    install_units(paths).await?;
    if !installation_only {
        activate_units(&paths.systemd_dir)?;
    }
    finished("Installed the Ployz units", started);
    if matches!(request.mode, InstallMode::PrepareHost { .. }) {
        install_docker(paths).await?;
    }
    // Before the daemon starts, so its own prefetch finds them present rather than pulling
    // them a second time beside these.
    if let Some(first_images) = first_images {
        first_images.finish().await;
    }

    if !installation_only && !restart_required {
        // A prior attempt may have activated these files without starting them.
        restart_required = verify_running_daemon(paths, &target).await.is_err();
    }
    let readiness = if installation_only {
        Readiness::InstallationOnly
    } else {
        let started = Instant::now();
        if restart_required {
            progress(MachineUpgradeStage::Restarting)?;
            restart_units()?;
        }
        progress(MachineUpgradeStage::Readiness)?;
        verify_running_daemon(paths, &target).await?;
        finished("Started ployzd", started);
        if downgrade {
            host::remove_unknown_fence(paths.layout.data_dir())?;
        }
        Readiness::Running
    };
    Ok(InstallOutcome {
        target: target.to_string(),
        readiness,
    })
}

fn restart_units() -> Result<(), Error> {
    // One transaction: a changed socket unit takes effect, and
    // After=ployz.socket starts the socket before the daemon.
    systemctl(
        "restart daemon",
        ["restart", Unit::PloyzSocket.name(), Unit::Ployz.name()],
    )?;
    systemctl(
        "restart volume plugin",
        ["try-restart", Unit::VolumePluginService.name()],
    )?;
    Ok(())
}

fn map_admission_error(error: mutation::Error) -> Error {
    match error {
        mutation::Error::Busy => Error::Busy,
        mutation::Error::Io(source) => Error::Io {
            stage: "claim Machine installation admission",
            source,
        },
    }
}

fn map_upgrade_reconciliation(error: upgrade::Error) -> Error {
    if matches!(error, upgrade::Error::Busy) {
        Error::Busy
    } else {
        Error::UpgradeReconciliation(Box::new(error))
    }
}

fn require_root() -> Result<(), Error> {
    let mut command = Command::new("id");
    command.arg("-u");
    let output = run_command("check installation privilege", &mut command)?;
    if String::from_utf8_lossy(&output.stdout).trim() == "0" {
        Ok(())
    } else {
        Err(Error::NotRoot)
    }
}

fn verify_system(install_only: bool) -> Result<(), Error> {
    if std::env::consts::OS != "linux" {
        return Err(Error::UnsupportedOs);
    }
    daemon_archive()?;
    if !command_exists("tar") {
        return Err(Error::Command {
            stage: "preflight daemon archive extraction".into(),
            message: "tar is required to extract Ployz release archives".into(),
        });
    }
    if !install_only && !Path::new("/run/systemd/system").is_dir() {
        return Err(Error::SystemdRequired);
    }
    Ok(())
}

pub(super) fn daemon_archive() -> Result<&'static str, Error> {
    let architecture = std::env::consts::ARCH;
    ployz_core::daemon_archive(architecture)
        .ok_or_else(|| Error::UnsupportedArchitecture(architecture.into()))
}

fn sudo_user() -> Option<String> {
    std::env::var("SUDO_USER")
        .ok()
        .filter(|user| !user.is_empty())
}

/// Says that `step` is done and how long it took since `started`, so an install shows where its
/// time goes.
pub(super) fn finished(step: &str, started: Instant) {
    println!("{step} ({:.1}s)", started.elapsed().as_secs_f64());
}

/// A refusal at `stage`, worded for the user.
pub(super) fn refuse(stage: &str, message: impl Into<String>) -> Error {
    Error::Refused {
        stage: stage.into(),
        message: message.into(),
    }
}

pub(super) fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|directory| {
            let candidate = directory.join(name);
            candidate.is_file()
                && candidate
                    .metadata()
                    .is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
        })
    })
}

pub(super) fn run_command(
    stage: impl Into<String>,
    command: &mut Command,
) -> Result<Output, Error> {
    let stage = stage.into();
    let output = command.output().map_err(|source| Error::Spawn { source })?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(Error::Command {
            stage,
            message: failure(&output),
        })
    }
}

/// What a failed host command said: its stderr, or its exit status when it printed nothing.
pub(super) fn failure(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if stderr.is_empty() {
        format!("exited with {}", output.status)
    } else {
        stderr
    }
}

pub(super) fn systemctl<const N: usize>(stage: &str, args: [&str; N]) -> Result<Output, Error> {
    let mut command = Command::new("systemctl");
    command.args(args);
    run_command(stage, &mut command)
}

pub(super) fn run_host<const N: usize>(
    stage: &str,
    program: &str,
    args: [&str; N],
) -> Result<Output, Error> {
    let mut command = Command::new(program);
    command.args(args);
    run_command(stage, &mut command)
}

pub(super) fn apt_get() -> Command {
    let mut command = Command::new("apt-get");
    command
        .args(["-o", "DPkg::Lock::Timeout=300"])
        .env("DEBIAN_FRONTEND", "noninteractive");
    command
}

pub(super) fn run_apt<const N: usize>(
    stage: &str,
    args: [&str; N],
    working_directory: Option<&Path>,
) -> Result<Output, Error> {
    let mut command = apt_get();
    command.args(args);
    if let Some(working_directory) = working_directory {
        command.current_dir(working_directory);
    }
    run_command(stage, &mut command)
}

#[cfg(test)]
mod tests {
    use std::{
        env,
        ffi::OsString,
        fs,
        io::Write,
        os::unix::fs::{PermissionsExt, symlink},
        process::Command,
    };

    use super::test_support::{fixture, run_contract_child_with_environment, write_script};
    use super::*;

    /// The text `UpgradeFailure` records and the CLI prints for each way a host step stops.
    #[test]
    fn host_step_failures_render_their_recorded_text() {
        assert_eq!(
            refuse("prepare ZFS storage", "no ZFS here").to_string(),
            "prepare ZFS storage: no ZFS here"
        );

        let mut missing = Command::new("/nonexistent/ployz-installer-test");
        let spawn = run_command("never shown", &mut missing).unwrap_err();
        assert_eq!(spawn.to_string(), "start host command");
        assert_eq!(
            ployz_core::error_chain::inline(&spawn),
            "start host command: No such file or directory (os error 2)"
        );

        let mut loud = Command::new("sh");
        loud.args(["-c", "echo boom >&2; exit 3"]);
        assert_eq!(
            run_command("run a loud step", &mut loud)
                .unwrap_err()
                .to_string(),
            "run a loud step: boom"
        );
        let mut quiet = Command::new("sh");
        quiet.args(["-c", "exit 3"]);
        assert_eq!(
            run_command("run a quiet step", &mut quiet)
                .unwrap_err()
                .to_string(),
            "run a quiet step: exited with exit status: 3"
        );
    }

    #[test]
    fn machine_files_stay_where_installed_machines_keep_them() {
        let paths = InstallPaths::production();
        assert_eq!(paths.layout.data_dir().as_os_str(), "/var/lib/ployz");
        assert_eq!(paths.layout.run_dir().as_os_str(), "/run/ployz");
        assert_eq!(paths.socket().as_os_str(), "/run/ployz/ployz.sock");
        assert_eq!(
            paths.layout.machine_pool_file().as_os_str(),
            "/var/lib/ployz-machine-pool"
        );
        assert_eq!(
            paths.device_pool.marker().as_os_str(),
            "/var/lib/ployz-machine-pool.device"
        );
        assert_eq!(paths.staging_dir.as_os_str(), "/var/tmp");
        assert_eq!(paths.sys_class_block.as_os_str(), "/sys/class/block");
        assert_eq!(paths.zfs_module.as_os_str(), "/sys/module/zfs");
        assert_eq!(
            prepare::prepare_dir(&paths).as_os_str(),
            "/var/lib/ployz/prepare"
        );
        assert_eq!(
            prepare::state_path(&paths).as_os_str(),
            "/var/lib/ployz/prepare/state.json"
        );
    }

    #[test]
    fn accepted_roots_keep_the_spelling_they_were_typed_with() {
        let paths = InstallPaths::system("/var//lib/ployz/", "/run//ployz");
        assert_eq!(paths.layout.data_dir().as_os_str(), "/var//lib/ployz/");
        assert_eq!(paths.layout.run_dir().as_os_str(), "/run//ployz");
        assert_eq!(paths.socket().as_os_str(), "/run//ployz/ployz.sock");
        assert_eq!(
            prepare::prepare_dir(&paths).as_os_str(),
            "/var//lib/ployz/prepare"
        );
        assert_eq!(
            prepare::state_path(&paths).as_os_str(),
            "/var//lib/ployz/prepare/state.json"
        );
        assert_eq!(
            paths.device_pool.marker().as_os_str(),
            "/var/lib/ployz-machine-pool.device"
        );
    }

    #[tokio::test]
    async fn system_install_rejects_nonstandard_machine_paths_before_mutation() {
        let fixture = fixture("nonstandard-paths");
        let request = InstallRequest {
            release: MachineRelease::Exact(MachineVersion::parse("1.2.3").unwrap()),
            mode: InstallMode::InstallationOnly,
        };
        let standard = MachineLayout::production();

        for (data_dir, socket) in [
            (fixture.path(), standard.socket().as_path()),
            (standard.data_dir(), fixture.path()),
        ] {
            let error = install(request.clone(), None, data_dir, socket)
                .await
                .unwrap_err();
            assert!(matches!(error, Error::NonstandardPaths(_)));
        }
        assert!(fs::read_dir(fixture.path()).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn installation_interface_contract() {
        if let Ok(case) = env::var("PLOYZ_INSTALLER_CONTRACT_CASE") {
            run_installation_case(&case).await;
            let root = PathBuf::from(env::var_os("PLOYZ_INSTALLER_CONTRACT_ROOT").unwrap());
            fs::write(root.join("child-completed"), format!("installation:{case}")).unwrap();
            return;
        }

        for case in [
            "success",
            "install-only",
            "installed-units",
            "failed-units",
            "same-target",
            "missing",
            "missing-tar",
            "bad-checksum",
            "corrupt",
            "unsigned",
            "tampered-checksums",
            "rejected-executable",
            "hung-executable",
            "busy",
            "staged-downgrade-fenced",
            "staged-downgrade-unread-fence",
        ] {
            let fixture = fixture(case);
            create_installation_fixture(fixture.path(), case);
            run_contract_child(
                "installer::tests::installation_interface_contract",
                fixture.path(),
                case,
            );
        }
    }

    #[test]
    fn software_only_prerequisite_contract() {
        if env::var_os("PLOYZ_SOFTWARE_PREREQUISITE_CONTRACT").is_some() {
            let root = PathBuf::from(env::var_os("PLOYZ_INSTALLER_CONTRACT_ROOT").unwrap());
            let paths = InstallPaths::at(&root);
            assert!(matches!(
                verify_software_prerequisites(&paths),
                Err(Error::Command { stage, message })
                    if stage == "software-only preflight"
                        && message
                            == "Docker is not installed; run ployzd install without --software-only first"
            ));
            fs::write(root.join("child-completed"), "software-prerequisite").unwrap();
            return;
        }

        let fixture = fixture("software-prerequisite");
        fs::create_dir_all(fixture.path().join("commands")).unwrap();
        run_contract_child_with_environment(
            "installer::tests::software_only_prerequisite_contract",
            fixture.path(),
            OsString::from("PLOYZ_SOFTWARE_PREREQUISITE_CONTRACT"),
            OsString::from("1"),
            "software-prerequisite",
            [],
        );
    }

    #[test]
    fn zfs_candidate_download_contract() {
        if env::var_os("PLOYZ_ZFS_CANDIDATE_CONTRACT").is_some() {
            let root = PathBuf::from(env::var_os("PLOYZ_INSTALLER_CONTRACT_ROOT").unwrap());
            super::storage::install_zfs_packages("test-kernel", &InstallPaths::at(&root)).unwrap();
            fs::write(root.join("child-completed"), "zfs-candidate").unwrap();
            return;
        }

        let fixture = fixture("zfs-candidate");
        let commands = fixture.path().join("commands");
        fs::create_dir_all(&commands).unwrap();
        let marker = fixture.path().join("installed");
        write_script(
            &commands.join("apt-cache"),
            "[ \"$2\" = linux-main-modules-zfs-test-kernel ]",
        );
        write_script(
            &commands.join("dpkg-query"),
            "if [ -f \"$PLOYZ_ZFS_INSTALLED\" ]; then echo /lib/modules/test-kernel/kernel/zfs.ko; exit 0; fi\nexit 1",
        );
        write_script(
            &commands.join("apt-get"),
            "case \"$*\" in\n  *download*) : > module.deb ;;\n  *install*) : > \"$PLOYZ_ZFS_INSTALLED\"; if [ -e \"$PLOYZ_INSTALLER_CONTRACT_ROOT/man-db/auto-update\" ]; then : > \"$PLOYZ_INSTALLER_CONTRACT_ROOT/man-db-rebuilt\"; fi ;;\nesac",
        );
        fs::create_dir_all(fixture.path().join("man-db")).unwrap();
        fs::write(fixture.path().join("man-db/auto-update"), "").unwrap();
        write_script(
            &commands.join("dpkg-deb"),
            "echo /lib/modules/test-kernel/kernel/zfs.ko",
        );
        run_contract_child_with_environment(
            "installer::tests::zfs_candidate_download_contract",
            fixture.path(),
            OsString::from("PLOYZ_ZFS_CANDIDATE_CONTRACT"),
            OsString::from("1"),
            "zfs-candidate",
            [(
                OsString::from("PLOYZ_ZFS_INSTALLED"),
                marker.into_os_string(),
            )],
        );
        assert!(fixture.path().join("installed").is_file());
        assert!(!fixture.path().join("man-db-rebuilt").exists());
        assert!(fixture.path().join("man-db/auto-update").is_file());
    }

    async fn run_installation_case(case: &str) {
        let root = PathBuf::from(env::var_os("PLOYZ_INSTALLER_CONTRACT_ROOT").unwrap());
        let paths = InstallPaths::at(&root);
        fs::create_dir_all(&paths.bin_dir).unwrap();
        let existing = match case {
            "success" | "install-only" | "installed-units" | "failed-units" => None,
            "same-target" => Some(write_existing_daemon(&paths, "1.2.3")),
            "staged-downgrade-fenced" | "staged-downgrade-unread-fence" => {
                Some(write_existing_daemon(&paths, "1.2.4"))
            }
            _ => Some(write_existing_daemon(&paths, "1.2.2")),
        };
        if case == "install-only" {
            fs::remove_file(root.join("commands/dockerd")).unwrap();
        }
        if case == "missing-tar" {
            fs::remove_file(root.join("commands/tar")).unwrap();
        }
        if matches!(case, "installed-units" | "failed-units") {
            fs::create_dir_all(&paths.systemd_dir).unwrap();
        }

        let request = InstallRequest {
            release: MachineRelease::Exact(MachineVersion::parse("1.2.3").unwrap()),
            mode: InstallMode::InstallationOnly,
        };
        let source = ReleaseSource::Local(root.join("release"));
        let result = if case == "busy" {
            let admission =
                mutation::MutationGate::new(paths.layout.run_dir(), paths.layout.data_dir());
            let _held = admission.try_installation().unwrap();
            install_at(&source, request, paths.clone()).await
        } else {
            install_at(&source, request, paths.clone()).await
        };

        match case {
            "success" | "install-only" => {
                let outcome = result.unwrap();
                assert_eq!(outcome.target, "1.2.3");
                assert_eq!(outcome.readiness, Readiness::InstallationOnly);
                assert!(paths.bin_dir.join("ployzd").is_file());
                assert!(paths.systemd_dir.join("ployz.service").is_file());
                assert!(paths.systemd_dir.join("ployz.socket").is_file());
                let service = fs::read_to_string(paths.systemd_dir.join("ployz.service")).unwrap();
                assert!(
                    service.contains(&format!("ExecStart={}/ployzd\n", paths.bin_dir.display())),
                    "a daemon that rejects install-units leaves this release's units: {service}"
                );
                if case == "install-only" {
                    assert!(!root.join("forbidden-invocation").exists());
                    assert!(!paths.layout.data_dir().exists());
                }
            }
            "installed-units" => {
                result.unwrap();
                let written = format!(
                    "written by installed 1.2.3 for {} {}\n",
                    paths.bin_dir.display(),
                    paths.layout.run_dir().display()
                );
                for unit in ["ployz.service", "ployz-volume-plugin.service"] {
                    assert_eq!(
                        fs::read_to_string(paths.systemd_dir.join(unit)).unwrap(),
                        written,
                        "{unit} was not written by the installed daemon"
                    );
                }
            }
            "failed-units" => {
                let error = result.unwrap_err().to_string();
                assert!(
                    error.contains("units: permission denied"),
                    "a failing install-units surfaces its stderr: {error}"
                );
                assert!(
                    !paths.systemd_dir.join("ployz.service").exists(),
                    "a failing install-units does not fall back to this release's units"
                );
            }
            "same-target" => {
                let outcome = result.unwrap();
                assert_eq!(outcome.target, "1.2.3");
                assert!(!paths.bin_dir.join("ployzd.previous").exists());
            }
            "busy" => assert!(matches!(result, Err(Error::Busy))),
            "staged-downgrade-fenced" | "staged-downgrade-unread-fence" => {
                assert!(
                    matches!(&result, Err(Error::Refused { message, .. }) if message.contains("without --install-only")),
                    "a staged downgrade went ahead without iptables showing no fence: {result:?}"
                );
                assert_eq!(
                    fs::read(paths.bin_dir.join("ployzd")).unwrap(),
                    existing.as_deref().unwrap(),
                    "a refused downgrade swapped the release"
                );
            }
            "missing-tar" => assert!(matches!(
                result,
                Err(Error::Command { stage, message })
                    if stage == "preflight daemon archive extraction"
                        && message == "tar is required to extract Ployz release archives"
            )),
            "hung-executable" => {
                assert!(matches!(
                    result,
                    Err(Error::Command { stage, message })
                        if stage == "preflight staged daemon" && message == "timed out after 100ms"
                ));
            }
            "bad-checksum" => assert!(matches!(
                result,
                Err(Error::Verification(message))
                    if message
                        == format!("checksums.txt has no hash for {}", daemon_archive().unwrap())
            )),
            "corrupt" => assert!(matches!(
                result,
                Err(Error::Verification(message))
                    if message.contains(daemon_archive().unwrap())
                        && message.contains("checksum was")
                        && message.contains("expected")
            )),
            "unsigned" => assert!(
                matches!(result, Err(Error::Unsigned(ref version)) if version.to_string() == "1.2.3"),
                "an unsigned release was accepted: {result:?}"
            ),
            "tampered-checksums" => assert!(
                matches!(
                    result,
                    Err(Error::Signature(
                        ployz_core::ReleaseSignatureError::Invalid(_)
                    ))
                ),
                "a tampered checksums file was accepted: {result:?}"
            ),
            "missing" | "rejected-executable" => {
                assert!(result.is_err(), "{case} artifact was accepted");
            }
            other => panic!("unknown contract case {other}"),
        }
        if let Some(existing) = existing {
            assert_eq!(fs::read(paths.bin_dir.join("ployzd")).unwrap(), existing);
        }
    }

    pub(super) fn create_installation_fixture(root: &Path, case: &str) {
        let commands = root.join("commands");
        let release = root.join("release");
        let payload = root.join("payload");
        fs::create_dir_all(&commands).unwrap();
        fs::create_dir_all(&release).unwrap();
        fs::create_dir_all(&payload).unwrap();
        write_script(&commands.join("id"), "if [ \"$1\" = -u ]; then echo 0; fi");
        write_script(&commands.join("dockerd"), "exit 0");
        // Holds no rule and no chain, and says what it was asked.
        for xtables in ["iptables", "ip6tables"] {
            write_script(
                &commands.join(xtables),
                &format!(
                    "if [ -n \"${{PLOYZ_INSTALLER_CONTRACT_ROOT:-}}\" ]; then echo \"{xtables} $*\" >> \"$PLOYZ_INSTALLER_CONTRACT_ROOT/iptables.log\"; fi\nexit 1"
                ),
            );
        }
        match case {
            "staged-downgrade-fenced" => write_script(
                &commands.join("iptables"),
                "echo -P FORWARD DROP\necho -N PLOYZ-FENCE",
            ),
            // iptables exits 4 when another writer holds its lock past the wait, as through
            // a firewall reload.
            "staged-downgrade-unread-fence" => write_script(&commands.join("iptables"), "exit 4"),
            _ => {}
        }
        symlink("/usr/bin/tar", commands.join("tar")).unwrap();
        symlink("/usr/bin/gzip", commands.join("gzip")).unwrap();
        symlink("/usr/bin/sleep", commands.join("sleep")).unwrap();

        let daemon = match case {
            "rejected-executable" => "case \"$1\" in version) echo 9.9.9 ;; esac",
            "hung-executable" => "case \"$1\" in version) sleep 1; echo 1.2.3 ;; esac",
            "installed-units" => INSTALLED_UNITS_DAEMON,
            "failed-units" => {
                "case \"$1\" in version) echo 1.2.3 ;; install-units) echo 'units: permission denied' >&2; exit 1 ;; *) exit 2 ;; esac"
            }
            _ => "case \"$1\" in version) echo 1.2.3 ;; *) exit 2 ;; esac",
        };
        write_script(&payload.join("ployzd"), daemon);
        write_script(&payload.join("ployz-uninstall"), "exit 0");
        if case == "install-only" {
            write_script(
                &commands.join("id"),
                "if [ \"$1\" = -u ]; then echo 0; else echo id >> \"$PLOYZ_INSTALLER_FORBIDDEN\"; exit 97; fi",
            );
            for command in [
                "apt-get",
                "dnf",
                "yum",
                "pacman",
                "zypper",
                "bash",
                "docker",
                "systemctl",
            ] {
                write_script(
                    &commands.join(command),
                    "echo \"$0\" >> \"$PLOYZ_INSTALLER_FORBIDDEN\"; exit 97",
                );
            }
        }
        if case != "missing" {
            let archive = release.join(daemon_archive().unwrap());
            let status = Command::new("tar")
                .args(["-czf"])
                .arg(&archive)
                .args(["-C"])
                .arg(&payload)
                .args(["ployzd", "ployz-uninstall"])
                .status()
                .unwrap();
            assert!(status.success());
            let checksum = String::from_utf8(
                Command::new("sha256sum")
                    .arg(&archive)
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .to_owned();
            fs::write(
                release.join("checksums.txt"),
                format!("{checksum}  {}\n", daemon_archive().unwrap()),
            )
            .unwrap();
            if case == "corrupt" {
                fs::OpenOptions::new()
                    .append(true)
                    .open(archive)
                    .unwrap()
                    .write_all(b"corrupt")
                    .unwrap();
            }
        } else {
            fs::write(
                release.join("checksums.txt"),
                format!("{}  {}\n", "0".repeat(64), daemon_archive().unwrap()),
            )
            .unwrap();
        }
        if case == "bad-checksum" {
            fs::write(release.join("checksums.txt"), "bad checksum\n").unwrap();
        }
        if case != "unsigned" {
            let checksums = fs::read(release.join("checksums.txt")).unwrap();
            fs::write(
                release.join("checksums.txt.minisig"),
                ployz_testkit::release_key::sign_release(
                    &checksums,
                    &MachineVersion::parse("1.2.3").unwrap(),
                ),
            )
            .unwrap();
        }
        if case == "tampered-checksums" {
            let path = release.join("checksums.txt");
            let mut checksums = fs::read(&path).unwrap();
            *checksums.first_mut().unwrap() ^= 1;
            fs::write(path, checksums).unwrap();
        }
    }

    const INSTALLED_UNITS_DAEMON: &str = r#"case "$1" in
  version) echo 1.2.3 ;;
  install-units)
    while [ $# -gt 1 ]; do
      case "$1" in --bin-dir) bin=$2 ;; --run-dir) run=$2 ;; --systemd-dir) dir=$2 ;; esac
      shift
    done
    for unit in ployz.service ployz.socket ployz-volume-plugin.socket ployz-volume-plugin.service; do
      echo "written by installed 1.2.3 for $bin $run" > "$dir/$unit"
    done ;;
  *) exit 2 ;;
esac"#;

    pub(super) fn write_existing_daemon(paths: &InstallPaths, version: &str) -> Vec<u8> {
        fs::create_dir_all(&paths.bin_dir).unwrap();
        let existing =
            format!("#!/bin/sh\ncase \"$1\" in version) echo {version} ;; *) exit 2 ;; esac\n")
                .into_bytes();
        fs::write(paths.bin_dir.join("ployzd"), &existing).unwrap();
        fs::set_permissions(
            paths.bin_dir.join("ployzd"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        existing
    }

    fn run_contract_child(test: &str, root: &Path, case: &str) {
        let key = OsString::from("PLOYZ_INSTALLER_CONTRACT_CASE");
        let value = OsString::from(case);
        let completion = format!("installation:{case}");
        if case == "install-only" {
            run_contract_child_with_environment(
                test,
                root,
                key,
                value,
                &completion,
                [(
                    OsString::from("PLOYZ_INSTALLER_FORBIDDEN"),
                    root.join("forbidden-invocation").into_os_string(),
                )],
            );
        } else {
            run_contract_child_with_environment(test, root, key, value, &completion, []);
        }
    }
}
