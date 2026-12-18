use ployz_core::{error_chain, shell};
use std::{
    env,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use ployz_core::{Hint, RpcErrorCode, StoragePreparation};
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

use crate::coded::Coded;
use crate::context::{Connection, ConnectionError, SshDestination, Transport};

mod bootstrap;
mod preflight;
#[cfg(test)]
mod setup_tests;

use bootstrap::{Bootstrap, Installer, Release};
pub use preflight::{DockerConsent, Refusal, ShownBlocker};

/// Where the installer puts `ployzd` on a Machine.
pub(crate) const INSTALLED_DAEMON: &str = "/usr/local/bin/ployzd";

/// Whether this process runs as root.
#[must_use]
pub fn process_is_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// A failure while preparing a Machine through the shared daemon installer.
#[derive(Debug, Error)]
pub enum ProvisionError {
    #[error(transparent)]
    Release(#[from] ployz_core::ValueError),
    #[error("remote machine destination is required")]
    MissingDestination,
    #[error("Machine provisioning requires an SSH destination, not {0}")]
    RemoteTransport(crate::shown::Shown),
    /// The SSH destination is malformed or uses a removed transport spelling.
    #[error(transparent)]
    Connection(#[from] ConnectionError),
    #[error("local ssh client not found; install an ssh client")]
    SshClientMissing,
    /// The initial remote identity command could not be run.
    #[error("Could not run ssh whoami on the Machine.")]
    Whoami(#[source] io::Error),
    /// The initial remote identity command exited unsuccessfully.
    #[error("ssh whoami failed: {0}")]
    WhoamiFailed(String),
    #[error("ssh whoami returned non-UTF-8 output")]
    WhoamiUtf8,
    #[error("ssh whoami returned an empty user")]
    EmptyUser,
    /// ssh refused a host key this computer has never seen, with nobody at a terminal to
    /// trust it.
    #[error("This computer doesn't know the SSH host key of {} yet.", .destination.host())]
    HostKeyUnknown {
        destination: SshDestination,
        /// The command line again, trusting the key.
        accept: String,
    },
    /// The host's key differs from the one in known_hosts.
    #[error(
        "The SSH host key of {} changed since this computer last connected. Check the change with your host provider before you trust it.",
        .destination.host()
    )]
    HostKeyChanged {
        destination: SshDestination,
        /// The known_hosts entry `ssh-keygen -R` removes.
        entry: String,
    },
    /// ssh didn't log in within the deadline of a run that can't answer a prompt.
    #[error("SSH to {} didn't log in within {seconds}s.", .destination.host())]
    SshDeadline {
        destination: SshDestination,
        seconds: u64,
        /// The login to try by hand, to see what ssh waits for.
        probe: String,
    },
    /// The remote sudo preflight could not be run.
    #[error("Could not check sudo on the Machine.")]
    Sudo(#[source] io::Error),
    /// A non-root remote user could not authenticate with sudo.
    #[error("remote user {user} could not authenticate or obtain sudo privileges to install Ployz")]
    SudoRequired { user: String },
    /// The remote platform inspection command could not be run.
    #[error("Could not inspect the Machine platform.")]
    Platform(#[source] io::Error),
    /// The remote platform inspection command exited unsuccessfully.
    #[error("remote Machine platform inspection failed: {0}")]
    PlatformFailed(String),
    #[error("remote Machine platform inspection returned non-UTF-8 output")]
    PlatformUtf8,
    #[error("Ployz Machine must be Linux")]
    UnsupportedOs,
    #[error("unsupported Machine architecture: {0}")]
    UnsupportedArchitecture(String),
    /// A bootstrap filesystem or process operation failed.
    #[error("Could not {stage}.")]
    BootstrapIo {
        stage: &'static str,
        #[source]
        source: io::Error,
    },
    /// A bootstrap process exited unsuccessfully.
    #[error("{stage} exited with {status}")]
    BootstrapCommand {
        stage: &'static str,
        status: std::process::ExitStatus,
    },
    /// A bootstrap checksum or version did not match the current CLI release.
    #[error("bootstrap verification: {0}")]
    BootstrapVerification(String),
    #[error(
        "This Server runs Ployz {0} on another release line. Use its matching CLI or add a fresh Server."
    )]
    IncompatibleDaemon(ployz_core::MachineVersion),
    /// The bootstrap release publishes no signature.
    #[error("Release {0} is not signed, and Ployz installs only signed releases.")]
    BootstrapUnsigned(ployz_core::MachineVersion),
    /// The bootstrap release is not signed by the Ployz release key.
    #[error("bootstrap verification")]
    BootstrapSignature(#[source] ployz_core::ReleaseSignatureError),
    /// A published bootstrap release could not be downloaded.
    #[error("{headline}")]
    BootstrapDownload {
        headline: &'static str,
        #[source]
        source: ployz_core::MirrorsUnreachable,
    },
    /// The bootstrap or its local release files could not be copied to the Machine.
    #[error("Could not transfer the bootstrap release to the Machine.")]
    Transfer(#[source] io::Error),
    /// Remote staging or transfer exited unsuccessfully.
    #[error("bootstrap release transfer exited with {status}")]
    TransferFailed { status: std::process::ExitStatus },
    /// The shared Machine installer could not be spawned.
    #[error("Could not run the Ployz installer.")]
    Install(#[source] io::Error),
    /// The shared Machine installer exited unsuccessfully.
    #[error("Ployz installer exited with {status}")]
    InstallFailed { status: std::process::ExitStatus },
    /// The local installer exited unsuccessfully, and this was the last message it wrote, with its indented causes below.
    #[error("{reason}")]
    InstallRefused { reason: String },
    /// The Server's First Key could not be armed with this computer's key.
    #[error(
        "Could not give the Server this computer's key: ployzd arm-first-key exited with {status}. Upgrade ployz on the Server, or run ployz server add --command and the line it prints there."
    )]
    FirstKeyFailed { status: std::process::ExitStatus },
    /// Remote bootstrap cleanup could not be run.
    #[error("Could not remove the remote bootstrap.")]
    Cleanup(#[source] io::Error),
    /// Remote bootstrap cleanup exited unsuccessfully.
    #[error("remote bootstrap cleanup exited with {status}")]
    CleanupFailed { status: std::process::ExitStatus },
    /// Setup failed and the subsequent remote cleanup also failed. The causes
    /// are the setup's; the cleanup's failure goes in `details.cleanup` and
    /// `remove` becomes the `next:` line.
    #[error("{}; the remote bootstrap was not cleaned up.", .primary.to_string().trim_end_matches('.'))]
    CleanupAfter {
        primary: Box<ProvisionError>,
        #[source]
        causes: Option<ployz_core::error_chain::JoinedChain>,
        cleanup: Box<ProvisionError>,
        /// The command that removes what was left behind.
        remove: String,
    },
    #[error("run this command with sudo")]
    NotRoot,
    /// ZFS was selected while installation was explicitly disabled.
    #[error("zfs storage preparation requires the installer; remove --no-install")]
    ZfsWithoutInstaller,
    /// What stops Ployz on the Server, found before anything was installed on it or changed.
    #[error("{0}")]
    Blocked(Box<preflight::Refusal>),
    #[error("Could not check this Server before installing.")]
    Probe(#[source] ployz_host::Error),
    #[error("Could not check the Server before installing: {0}")]
    RemoteProbe(String),
    #[error(transparent)]
    Prompt(#[from] crate::ui::PromptError),
}

impl ProvisionError {
    /// The refusal this failure reports.
    #[must_use]
    pub fn refusal(&self) -> Option<&preflight::Refusal> {
        if let Self::Blocked(refusal) = self {
            return Some(refusal);
        }
        if let Self::CleanupAfter { primary, .. } = self {
            return primary.refusal();
        }
        None
    }
}

impl Coded for ProvisionError {
    fn code(&self) -> RpcErrorCode {
        match self {
            ProvisionError::CleanupAfter { primary, .. } => primary.code(),
            ProvisionError::Release(_)
            | ProvisionError::MissingDestination
            | ProvisionError::RemoteTransport(_)
            | ProvisionError::Connection(_)
            | ProvisionError::ZfsWithoutInstaller => RpcErrorCode::InvalidArgument,
            ProvisionError::HostKeyUnknown { .. } => RpcErrorCode::ConfirmationRequired,
            ProvisionError::Blocked(refusal) if refusal.fix.is_some() => {
                RpcErrorCode::ConfirmationRequired
            }
            ProvisionError::Blocked(_) => RpcErrorCode::Unsupported,
            ProvisionError::NotRoot
            | ProvisionError::SudoRequired { .. }
            | ProvisionError::HostKeyChanged { .. } => RpcErrorCode::Unauthenticated,
            ProvisionError::UnsupportedOs
            | ProvisionError::UnsupportedArchitecture(_)
            | ProvisionError::IncompatibleDaemon(_)
            | ProvisionError::BootstrapUnsigned(_) => RpcErrorCode::Unsupported,
            ProvisionError::SshClientMissing
            | ProvisionError::Whoami(_)
            | ProvisionError::WhoamiFailed(_)
            | ProvisionError::Sudo(_)
            | ProvisionError::Platform(_)
            | ProvisionError::PlatformFailed(_)
            | ProvisionError::SshDeadline { .. }
            | ProvisionError::BootstrapDownload { .. }
            | ProvisionError::Transfer(_)
            | ProvisionError::TransferFailed { .. } => RpcErrorCode::Unavailable,
            ProvisionError::WhoamiUtf8
            | ProvisionError::EmptyUser
            | ProvisionError::PlatformUtf8
            | ProvisionError::BootstrapIo { .. }
            | ProvisionError::BootstrapCommand { .. }
            | ProvisionError::BootstrapVerification(_)
            | ProvisionError::BootstrapSignature(_)
            | ProvisionError::Install(_)
            | ProvisionError::InstallFailed { .. }
            | ProvisionError::InstallRefused { .. }
            | ProvisionError::FirstKeyFailed { .. }
            | ProvisionError::Cleanup(_)
            | ProvisionError::CleanupFailed { .. }
            | ProvisionError::Probe(_)
            | ProvisionError::RemoteProbe(_)
            | ProvisionError::Prompt(_) => RpcErrorCode::Internal,
        }
    }

    fn evidence(&self) -> Option<Value> {
        if let Self::Blocked(refusal) = self {
            return Some(serde_json::json!({
                "headline": refusal.headline,
                "blockers": refusal.blockers,
                "fix": refusal.fix.as_ref().map(|_| "replace_docker"),
                "fixNote": refusal.fix_note,
            }));
        }
        let Self::CleanupAfter { cleanup, .. } = self else {
            return None;
        };
        let mut lines = vec![cleanup.to_string()];
        lines.extend(error_chain::causes(cleanup.as_ref()));
        Some(serde_json::json!({ "cleanup": lines }))
    }

    fn hints(&self) -> Vec<Hint> {
        if let Self::CleanupAfter { remove, .. } = self {
            return vec![Hint::Next(remove.clone())];
        }
        if let Self::HostKeyUnknown { accept, .. } = self {
            return vec![Hint::Next(accept.clone())];
        }
        if let Self::Blocked(refusal) = self
            && let Some(rerun) = &refusal.fix
        {
            return vec![Hint::Next(rerun.clone())];
        }
        if let Self::HostKeyChanged { entry, .. } = self {
            return vec![Hint::Next(format!("ssh-keygen -R {}", shell::quote(entry)))];
        }
        if let Self::SshDeadline { probe, .. } = self {
            return vec![Hint::Inspect(probe.clone())];
        }
        Vec::new()
    }
}

/// Why `--storage none` is not recommended; said once when a Server starts without ZFS.
const DOCKER_ONLY: &str = "Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive.";

pub fn announce_storage(storage: &StoragePreparation) {
    if storage == &StoragePreparation::None {
        crate::ui::warn(DOCKER_ONLY);
    }
}

/// What enrollment asks its installer to do on this host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Installation {
    /// Prepare the host and install the daemon, with `storage`.
    Host(StoragePreparation),
    /// Replace only the daemon binary with this CLI's version.
    Daemon,
}

enum Preparation<'user> {
    Host {
        storage: &'user StoragePreparation,
        group_user: Option<&'user str>,
        replace_docker: bool,
    },
    SoftwareOnly,
}

/// Whether the installer can install `version` from the stage, which holds only this CLI's
/// release. A channel or another version is still downloaded by the installer.
fn staged(version: &str) -> bool {
    version == env!("CARGO_PKG_VERSION")
}

fn install_arguments(version: &str, preparation: Preparation<'_>) -> Vec<OsString> {
    let mut arguments = vec!["install".into(), "--version".into(), version.into()];
    match preparation {
        Preparation::Host {
            storage,
            group_user,
            replace_docker,
        } => {
            arguments.extend(["--storage".into(), storage.to_string().into()]);
            if let Some(user) = group_user {
                arguments.extend(["--group-user".into(), user.into()]);
            }
            if replace_docker {
                arguments.push("--replace-docker".into());
            }
        }
        Preparation::SoftwareOnly => arguments.push("--software-only".into()),
    }
    arguments
}

struct Remote {
    destination: SshDestination,
    key: PathBuf,
    timeout: std::time::Duration,
    host_keys: HostKeys,
    version_timeout: std::time::Duration,
    control_path: Option<PathBuf>,
    ssh: PathBuf,
    scp: PathBuf,
}

/// What the remote preflight learned before any bootstrap is acquired.
struct RemoteHost {
    user: String,
    architecture: String,
}

impl RemoteHost {
    fn via_sudo(&self) -> bool {
        self.user != "root"
    }

    fn install_arguments(
        &self,
        version: &str,
        storage: &StoragePreparation,
        replace_docker: bool,
    ) -> Vec<OsString> {
        install_arguments(
            version,
            Preparation::Host {
                storage,
                group_user: self.via_sudo().then_some(self.user.as_str()),
                replace_docker,
            },
        )
    }
}

/// Where `provision` installs and how it reaches it, as the command line gave them.
pub struct RemoteTarget {
    destination: Option<String>,
    ssh_key: Option<String>,
    timeout: std::time::Duration,
    host_keys: HostKeys,
}

/// How provisioning's ssh treats the host's key and any prompt.
#[derive(Clone, Debug)]
pub struct HostKeys {
    /// A person at a terminal can answer ssh's prompts: a new host key, a password, a
    /// passphrase. Otherwise ssh never asks, and logging in has a deadline.
    pub prompts: bool,
    /// `--accept-new-host-key`: trust a key this computer has never seen. A changed key is
    /// still refused.
    pub accept_new: bool,
    /// The command line again with `--accept-new-host-key`.
    pub accept: String,
}

impl RemoteTarget {
    #[must_use]
    pub fn new(
        destination: Option<String>,
        ssh_key: Option<String>,
        timeout: std::time::Duration,
        host_keys: HostKeys,
    ) -> Self {
        Self {
            destination,
            ssh_key,
            timeout,
            host_keys,
        }
    }
}

impl Remote {
    fn from_target(target: &RemoteTarget) -> Result<Self, ProvisionError> {
        let value = target
            .destination
            .as_ref()
            .ok_or(ProvisionError::MissingDestination)?;
        let connection = value.parse::<Connection>()?;
        let Transport::Ssh { destination, .. } = connection.transport() else {
            return Err(ProvisionError::RemoteTransport(connection.shown()));
        };
        Ok(Self {
            destination: destination.clone(),
            key: ssh_key(target.ssh_key.as_deref().expect("ssh-key has a default")),
            timeout: target.timeout,
            host_keys: target.host_keys.clone(),
            version_timeout: bootstrap::VERSION_TIMEOUT,
            control_path: crate::connect::control_path(),
            ssh: "ssh".into(),
            scp: "scp".into(),
        })
    }

    fn ssh(&self) -> Command {
        let mut command = Command::new(&self.ssh);
        command.args(self.common_arguments());
        if let Some(port) = self.destination.port() {
            command.args([OsString::from("-p"), port.to_string().into()]);
        }
        command.args(["-tt", self.destination.target()]);
        // ssh puts an inherited terminal in raw mode, which stops it for good when this run
        // is in the terminal's background, as under `timeout` or `&`.
        command.stdin(if self.host_keys.prompts {
            Stdio::inherit()
        } else {
            Stdio::null()
        });
        // Remote installer chatter is progress, not the result: stdout stays for `--json`.
        #[expect(
            clippy::disallowed_methods,
            reason = "ssh writes the installer's chatter itself"
        )]
        command.stdout(crate::ui::child_stderr());
        command
    }

    fn scp(&self) -> Command {
        let mut command = Command::new(&self.scp);
        command.args(self.common_arguments());
        if let Some(port) = self.destination.port() {
            command.args([OsString::from("-P"), port.to_string().into()]);
        }
        command
    }

    fn common_arguments(&self) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = crate::connect::ssh_control_args(
            self.control_path.as_deref(),
            crate::connect::SshMaster::Share,
        )
        .into_iter()
        .map(Into::into)
        .collect();
        arguments.extend([
            "-o".into(),
            format!("ConnectTimeout={}", self.timeout.as_secs().max(1)).into(),
            "-o".into(),
            if self.host_keys.prompts {
                "BatchMode=no"
            } else {
                "BatchMode=yes"
            }
            .into(),
        ]);
        if self.host_keys.accept_new {
            arguments.extend(["-o".into(), "StrictHostKeyChecking=accept-new".into()]);
        }
        arguments.extend(["-i".into(), self.key.as_os_str().to_owned()]);
        arguments
    }

    /// Why ssh failed to log in, when the host key is the reason.
    fn host_key_refusal(&self, stderr: &str) -> Option<ProvisionError> {
        let destination = self.destination.clone();
        if stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
            let host = destination.host();
            let entry = match destination.port() {
                Some(port) => format!("[{host}]:{port}"),
                None => host.to_owned(),
            };
            return Some(ProvisionError::HostKeyChanged { destination, entry });
        }
        stderr
            .contains("Host key verification failed")
            .then(|| ProvisionError::HostKeyUnknown {
                destination,
                accept: self.host_keys.accept.clone(),
            })
    }

    async fn platform(&self) -> Result<String, ProvisionError> {
        let mut command = self.ssh();
        command.arg("uname -s; uname -m").stdout(Stdio::piped());
        let output = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .output()
            .await
            .map_err(ProvisionError::Platform)?;
        if !output.status.success() {
            return Err(ProvisionError::PlatformFailed(
                self.without_user(String::from_utf8_lossy(&output.stderr).trim()),
            ));
        }
        let output = String::from_utf8(output.stdout).map_err(|_| ProvisionError::PlatformUtf8)?;
        let mut lines = output
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty());
        if lines.next() != Some("Linux") {
            return Err(ProvisionError::UnsupportedOs);
        }
        lines
            .next()
            .map(str::to_owned)
            .ok_or_else(|| ProvisionError::PlatformFailed("uname returned no architecture".into()))
    }

    /// Make the stage and write `release`'s signed checksums into it, for the installer to verify
    /// the staged archive with.
    async fn make_stage(&self, release: &Release, directory: &str) -> Result<(), ProvisionError> {
        let mut command = format!("mkdir -m 700 -- {}", shell::quote(directory));
        for (name, bytes) in release.signed_checksums() {
            command.push_str(&format!(
                " && printf %s {} > {}",
                shell::quote(&String::from_utf8_lossy(bytes)),
                shell::quote(&format!("{directory}/{name}"))
            ));
        }
        let mut create = self.ssh();
        create.arg(command);
        transfer_status(
            self.run_hiding_user(&mut tokio::process::Command::from(create))
                .await,
        )
    }

    /// Have the host download `release`'s archive into `directory` itself and extract its
    /// daemon, only once the archive's sha256 matches the one this computer verified. Errs with
    /// why it couldn't, as the host said it.
    async fn fetch(&self, release: &Release, directory: &str) -> Result<(), String> {
        let mut command = self.ssh();
        command
            .arg(fetch_command(release, directory))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            return Ok(());
        }
        let said = self.without_user(
            &(String::from_utf8_lossy(&output.stdout).into_owned()
                + &String::from_utf8_lossy(&output.stderr)),
        );
        Err(said
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty() && !line.starts_with("Shared connection"))
            .map_or_else(
                || format!("it exited with {}", output.status),
                str::to_owned,
            ))
    }

    async fn upload(
        &self,
        bootstrap: &Bootstrap,
        directory: &str,
        with_archive: bool,
    ) -> Result<(), ProvisionError> {
        let mut transfer = self.scp();
        transfer.arg(bootstrap.daemon());
        if with_archive {
            transfer.arg(bootstrap.archive());
        }
        transfer.arg(format!("{}:{}/", self.destination.copy_target(), directory));
        transfer_status(
            self.run_hiding_user(&mut tokio::process::Command::from(transfer))
                .await,
        )
    }

    async fn verify(&self, daemon: &str) -> Result<(), ProvisionError> {
        let mut command = self.ssh();
        command.arg(format!(
            "chmod 700 {path} && {path} version",
            path = shell::quote(daemon)
        ));
        bootstrap::verify_command_version(
            "preflight remote bootstrap daemon",
            command,
            self.version_timeout,
        )
        .await
    }

    async fn install(
        &self,
        daemon: &str,
        arguments: &[OsString],
        via_sudo: bool,
        release_dir: Option<&str>,
    ) -> Result<(), ProvisionError> {
        let mut environment = ployz_core::release_mirror_overrides();
        environment.extend(
            release_dir.map(|directory| (ployz_core::RELEASE_DIR_ENV, directory.to_owned())),
        );
        let mut command = self.ssh();
        command.arg(remote_command(daemon, arguments, via_sudo, &environment));
        installer_status(
            self.run_hiding_user(&mut tokio::process::Command::from(command))
                .await,
        )
    }

    async fn cleanup(&self, directory: &str) -> Result<(), ProvisionError> {
        let mut cleanup = self.ssh();
        cleanup.arg(format!("rm -rf -- {}", shell::quote(directory)));
        let status = self
            .run_hiding_user(&mut tokio::process::Command::from(cleanup))
            .await
            .map_err(ProvisionError::Cleanup)?;
        if status.success() {
            Ok(())
        } else {
            Err(ProvisionError::CleanupFailed { status })
        }
    }

    async fn settle(
        &self,
        daemon: &str,
        host: &RemoteHost,
        storage: &StoragePreparation,
        docker: &DockerConsent,
    ) -> Result<bool, ProvisionError> {
        let document = self.probe(daemon, host.via_sudo()).await?;
        preflight::settle(&document, storage, docker)
    }

    async fn probe(
        &self,
        daemon: &str,
        via_sudo: bool,
    ) -> Result<ployz_core::probe_document::ProbeDocument, ProvisionError> {
        let arguments = [
            OsString::from("install"),
            OsString::from("--probe"),
            OsString::from("--json"),
        ];
        let mut command = self.ssh();
        command
            .arg(remote_command(daemon, &arguments, via_sudo, &[]))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|error| ProvisionError::RemoteProbe(error.to_string()))?;
        if !output.status.success() {
            let said = self.without_user(
                &(String::from_utf8_lossy(&output.stdout).into_owned()
                    + &String::from_utf8_lossy(&output.stderr)),
            );
            return Err(ProvisionError::RemoteProbe(
                said.lines()
                    .map(str::trim)
                    .rfind(|line| !line.is_empty() && !line.starts_with("Shared connection"))
                    .map_or_else(
                        || format!("it exited with {}", output.status),
                        str::to_owned,
                    ),
            ));
        }
        // Under `ssh -tt` the host's stderr shares the terminal with the document.
        let said = String::from_utf8_lossy(&output.stdout);
        let document = said
            .find('{')
            .zip(said.rfind('}'))
            .and_then(|(start, end)| said.get(start..=end))
            .unwrap_or_default();
        serde_json::from_str(document)
            .map_err(|error| ProvisionError::RemoteProbe(error.to_string()))
    }

    async fn close_control_master(&self) {
        let Some(control_path) = self.control_path.as_deref() else {
            return;
        };
        let mut command = Command::new(&self.ssh);
        command.args(crate::connect::ssh_control_args(
            Some(control_path),
            crate::connect::SshMaster::Share,
        ));
        if let Some(port) = self.destination.port() {
            command.arg("-p").arg(port.to_string());
        }
        command.args(["-O", "exit", self.destination.target()]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = tokio::process::Command::from(command).status().await;
    }

    /// Confirm the remote user can install and report its architecture. With nobody to
    /// answer a prompt, logging in has a deadline: ssh can still stall after it connects.
    async fn preflight(&self) -> Result<RemoteHost, ProvisionError> {
        if self.host_keys.prompts {
            return self.log_in().await;
        }
        let deadline = self.timeout * 3;
        tokio::time::timeout(deadline, self.log_in())
            .await
            .map_err(|_| ProvisionError::SshDeadline {
                destination: self.destination.clone(),
                seconds: deadline.as_secs(),
                probe: self.probe_command(),
            })?
    }

    /// `ssh … true` with this run's port and key, never asking, to see why it doesn't log in.
    fn probe_command(&self) -> String {
        let port = self
            .destination
            .port()
            .map(|port| format!("-p {port} "))
            .unwrap_or_default();
        format!(
            "ssh -o BatchMode=yes {port}-i {} {} true",
            shell::quote(&self.key.to_string_lossy()),
            shell::quote(&format!("<USER>@{}", self.destination.host()))
        )
    }

    async fn run_hiding_user(
        &self,
        command: &mut tokio::process::Command,
    ) -> io::Result<std::process::ExitStatus> {
        use tokio::io::AsyncBufReadExt;

        let mut child = command.stderr(Stdio::piped()).spawn()?;
        if let Some(stderr) = child.stderr.take() {
            let mut reader = tokio::io::BufReader::new(stderr);
            let mut bytes = Vec::new();
            while reader
                .read_until(b'\n', &mut bytes)
                .await
                .is_ok_and(|read| read != 0)
            {
                crate::ui::note_inline(self.without_user(&String::from_utf8_lossy(&bytes)));
                bytes.clear();
            }
        }
        child.wait().await
    }

    fn without_user(&self, said: &str) -> String {
        said.replace(&format!("{}@", self.destination.user()), "<USER>@")
    }

    async fn log_in(&self) -> Result<RemoteHost, ProvisionError> {
        let mut whoami = self.ssh();
        whoami.arg("whoami").stdout(Stdio::piped());
        let output = tokio::process::Command::from(whoami)
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    ProvisionError::SshClientMissing
                } else {
                    ProvisionError::Whoami(error)
                }
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(self.host_key_refusal(&stderr).unwrap_or_else(|| {
                ProvisionError::WhoamiFailed(self.without_user(stderr.trim()))
            }));
        }
        let user = String::from_utf8(output.stdout).map_err(|_| ProvisionError::WhoamiUtf8)?;
        let user = user.trim().to_owned();
        if user.is_empty() {
            return Err(ProvisionError::EmptyUser);
        }

        if user != "root" {
            let mut sudo = self.ssh();
            // `-n`: sudo fails instead of asking for a password nobody can type.
            sudo.arg(if self.host_keys.prompts {
                "sudo true"
            } else {
                "sudo -n true"
            });
            let status = self
                .run_hiding_user(tokio::process::Command::from(sudo).kill_on_drop(true))
                .await
                .map_err(ProvisionError::Sudo)?;
            if !status.success() {
                return Err(ProvisionError::SudoRequired { user });
            }
        }

        let architecture = self.platform().await?;
        Ok(RemoteHost { user, architecture })
    }

    async fn installed_is_current(&self) -> Result<bool, ProvisionError> {
        let mut command = self.ssh();
        command.arg(format!("{INSTALLED_DAEMON} version"));
        bootstrap::installed_is_current(command, self.version_timeout).await
    }

    /// Run the installer with the host's installed `ployzd`, which is this CLI's release, so
    /// no bootstrap is downloaded or staged.
    async fn install_installed(
        &self,
        host: &RemoteHost,
        version: &str,
        storage: &StoragePreparation,
        docker: &DockerConsent,
    ) -> Result<(), ProvisionError> {
        let result = async {
            let replace_docker = self.settle(INSTALLED_DAEMON, host, storage, docker).await?;
            self.install(
                INSTALLED_DAEMON,
                &host.install_arguments(version, storage, replace_docker),
                host.via_sudo(),
                None,
            )
            .await
        }
        .await;
        // Host preparation may add the SSH user to the ployz group. A multiplexed
        // session authenticated before installation retains its old group list.
        self.close_control_master().await;
        result
    }

    /// Stage `release`'s daemon on the host, verify and run it, then remove the stage. The host
    /// downloads the archive itself; only when it can't does this computer download and send it.
    async fn install_release(
        &self,
        host: &RemoteHost,
        release: &Release,
        version: &str,
        storage: &StoragePreparation,
        docker: &DockerConsent,
    ) -> Result<(), ProvisionError> {
        let remote_directory = format!("/tmp/ployz-bootstrap-{}", Uuid::new_v4());
        let remote_daemon = format!("{remote_directory}/ployzd");
        let release_dir = staged(version).then_some(remote_directory.as_str());
        let primary = async {
            self.make_stage(release, &remote_directory).await?;
            let started = std::time::Instant::now();
            match self.fetch(release, &remote_directory).await {
                Ok(()) => crate::ui::note(format!(
                    "The Server downloaded Ployz {} ({:.1}s)",
                    env!("CARGO_PKG_VERSION"),
                    started.elapsed().as_secs_f64()
                )),
                Err(reason) => {
                    crate::ui::note(format!(
                        "The Server couldn't download Ployz {} itself ({reason}), so this computer is sending it.",
                        env!("CARGO_PKG_VERSION")
                    ));
                    let bootstrap = release.download().await?;
                    self.upload(&bootstrap, &remote_directory, release_dir.is_some())
                        .await?;
                }
            }
            self.verify(&remote_daemon).await?;
            let replace_docker = self.settle(&remote_daemon, host, storage, docker).await?;
            let arguments = host.install_arguments(version, storage, replace_docker);
            self.install(&remote_daemon, &arguments, host.via_sudo(), release_dir)
                .await
        }
        .await;
        let cleanup = self.cleanup(&remote_directory).await;
        // Host preparation may add the SSH user to the ployz group. A multiplexed
        // session authenticated before installation retains its old group list.
        self.close_control_master().await;
        let remove = remove_command(&self.destination, &self.key, &remote_directory);
        finish_remote(primary, cleanup, remove)
    }
}

fn remove_command(destination: &SshDestination, key: &Path, directory: &str) -> String {
    let port = destination
        .port()
        .map(|port| format!("-p {port} "))
        .unwrap_or_default();
    format!(
        "ssh {port}-i {} {} rm -rf -- {}",
        shell::quote(&key.to_string_lossy()),
        shell::quote(&format!("<USER>@{}", destination.host())),
        shell::quote(directory)
    )
}

fn ssh_key(key: &str) -> PathBuf {
    key.strip_prefix("~/").map_or_else(
        || PathBuf::from(key),
        |relative| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join(relative)
        },
    )
}

/// The remote installer gets its environment, such as this CLI's mirror overrides, on its
/// command line: neither ssh nor sudo carries it.
fn remote_command(
    program: &str,
    arguments: &[OsString],
    via_sudo: bool,
    environment: &[(&str, String)],
) -> String {
    let mut command = String::new();
    if via_sudo {
        command.push_str("sudo ");
    }
    if !environment.is_empty() {
        command.push_str("env ");
        for (name, value) in environment {
            command.push_str(&shell::quote(&format!("{name}={value}")));
            command.push(' ');
        }
    }
    command.push_str(&shell::quote(program));
    for argument in arguments {
        command.push(' ');
        command.push_str(&shell::quote(&argument.to_string_lossy()));
    }
    command
}

/// The shell the host runs to download the archive from each URL in turn, check it against the
/// verified sha256 and extract the daemon, keeping the archive for the installer. It prints why
/// it stopped as its last line.
fn fetch_command(release: &Release, directory: &str) -> String {
    let archive = shell::quote(release.archive());
    let urls = release
        .urls()
        .iter()
        .map(|url| shell::quote(url))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "cd {directory} || exit 1; \
         command -v curl >/dev/null || {{ echo \"curl isn't installed\"; exit 1; }}; \
         for url in {urls}; do \
         curl -fsSL --retry 3 --connect-timeout 10 --speed-time 30 --speed-limit 1 -o {archive} \"$url\" && break; \
         rm -f {archive}; done; \
         [ -f {archive} ] || {{ echo \"it couldn't download {name}\"; exit 1; }}; \
         echo {sum} | sha256sum -c --status || {{ echo \"{name} didn't match the signed checksum\"; exit 1; }}; \
         tar -xzf {archive} ployzd",
        directory = shell::quote(directory),
        name = release.archive(),
        sum = shell::quote(&format!("{}  {}", release.sha256(), release.archive())),
    )
}

fn transfer_status(result: io::Result<std::process::ExitStatus>) -> Result<(), ProvisionError> {
    let status = result.map_err(ProvisionError::Transfer)?;
    if status.success() {
        Ok(())
    } else {
        Err(ProvisionError::TransferFailed { status })
    }
}

fn installer_status(result: io::Result<std::process::ExitStatus>) -> Result<(), ProvisionError> {
    let status = result.map_err(ProvisionError::Install)?;
    if status.success() {
        Ok(())
    } else {
        Err(ProvisionError::InstallFailed { status })
    }
}

fn finish_remote(
    primary: Result<(), ProvisionError>,
    cleanup: Result<(), ProvisionError>,
    remove: String,
) -> Result<(), ProvisionError> {
    match (primary, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(primary), Ok(())) => Err(primary),
        (Ok(()), Err(cleanup)) => Err(cleanup),
        (Err(primary), Err(cleanup)) => Err(ProvisionError::CleanupAfter {
            causes: error_chain::JoinedChain::of(error_chain::causes(&primary)),
            primary: Box::new(primary),
            cleanup: Box::new(cleanup),
            remove,
        }),
    }
}

/// Prepare a remote Linux Machine through its verified bootstrap daemon.
///
/// # Errors
///
/// Returns a [`ProvisionError`] when the SSH target or privilege preflight is
/// invalid, when platform inspection, bootstrap acquisition, checksum or version
/// verification fails, when staging or installation fails, or when the staged
/// bootstrap cannot be removed.
pub async fn provision_target(
    target: &RemoteTarget,
    version: &str,
    storage: &StoragePreparation,
    docker: &DockerConsent,
) -> Result<(), ProvisionError> {
    ployz_core::MachineRelease::parse_for_install(version)?;
    let remote = Remote::from_target(target)?;
    let host = remote.preflight().await?;
    if remote.installed_is_current().await? {
        return remote
            .install_installed(&host, version, storage, docker)
            .await;
    }
    let release = Release::verify_for_remote(&host.architecture).await?;
    remote
        .install_release(&host, &release, version, storage, docker)
        .await
}

/// Arm `line` as the First Key of the remote Server `target` names, unless its disk already
/// holds one, so a Cluster it founds through Ployz Cloud trusts this computer's key.
///
/// # Errors
///
/// Returns a [`ProvisionError`] when the SSH target or privilege preflight is invalid, or the
/// Server's `ployzd` can't arm it.
pub async fn arm_first_key(
    target: &RemoteTarget,
    line: &ployz_core::first_key::LineKey,
) -> Result<(), ProvisionError> {
    let remote = Remote::from_target(target)?;
    let host = remote.preflight().await?;
    let sudo = if host.user == "root" { "" } else { "sudo " };
    let mut command = remote.ssh();
    command.arg(format!(
        "{sudo}{INSTALLED_DAEMON} arm-first-key {}",
        shell::quote(&line.to_string())
    ));
    let status = remote
        .run_hiding_user(&mut tokio::process::Command::from(command))
        .await
        .map_err(ProvisionError::Install)?;
    if status.success() {
        Ok(())
    } else {
        Err(ProvisionError::FirstKeyFailed { status })
    }
}

/// Install and start local `ployzd` through a verified temporary daemon.
///
/// # Errors
///
/// Returns [`ProvisionError::NotRoot`] without local root privileges. It also
/// reports unsupported platforms, release acquisition and filesystem failures,
/// checksum or executable-version verification failures, and installer spawn or
/// non-zero exit failures.
pub async fn provision_local(
    version: &str,
    storage: &StoragePreparation,
    docker: &DockerConsent,
) -> Result<(), ProvisionError> {
    ployz_core::MachineRelease::parse_for_install(version)?;
    if !process_is_root() {
        return Err(ProvisionError::NotRoot);
    }
    if env::consts::OS != "linux" {
        return Err(ProvisionError::UnsupportedOs);
    }
    let document =
        ployz_host::probe(&ployz_host::HostPaths::system()).map_err(ProvisionError::Probe)?;
    let replace_docker = preflight::settle(&document, storage, docker)?;
    let group_user = env::var("SUDO_USER").ok().filter(|user| !user.is_empty());
    provision_local_with(
        version,
        Preparation::Host {
            storage,
            group_user: group_user.as_deref(),
            replace_docker,
        },
    )
    .await
}

/// Synchronize the local daemon binary without preparing host software or storage.
///
/// # Errors
///
/// Returns the first privilege, platform, bootstrap acquisition, checksum,
/// executable-version, process, or installation failure.
pub async fn synchronize_local_daemon() -> Result<(), ProvisionError> {
    provision_local_with(env!("CARGO_PKG_VERSION"), Preparation::SoftwareOnly).await
}

async fn provision_local_with(
    version: &str,
    preparation: Preparation<'_>,
) -> Result<(), ProvisionError> {
    if !process_is_root() {
        return Err(ProvisionError::NotRoot);
    }
    if env::consts::OS != "linux" {
        return Err(ProvisionError::UnsupportedOs);
    }
    match Installer::for_this_host(Path::new(INSTALLED_DAEMON)).await? {
        Installer::Installed(daemon) => run_installer(&daemon, None, version, preparation).await,
        Installer::Downloaded(bootstrap) => install_local(&bootstrap, version, preparation).await,
    }
}

async fn install_local(
    bootstrap: &Bootstrap,
    version: &str,
    preparation: Preparation<'_>,
) -> Result<(), ProvisionError> {
    bootstrap.verify_local_version().await?;
    let staged = staged(version).then(|| bootstrap.daemon().with_file_name(""));
    run_installer(bootstrap.daemon(), staged.as_deref(), version, preparation).await
}

async fn run_installer(
    daemon: &Path,
    release_dir: Option<&Path>,
    version: &str,
    preparation: Preparation<'_>,
) -> Result<(), ProvisionError> {
    use tokio::io::AsyncBufReadExt;

    #[expect(
        clippy::disallowed_methods,
        reason = "the installer writes its progress itself"
    )]
    let progress = crate::ui::child_stderr();
    let mut command = tokio::process::Command::new(daemon);
    if let Some(directory) = release_dir {
        command.env(ployz_core::RELEASE_DIR_ENV, directory);
    }
    let mut child = command
        .args(install_arguments(version, preparation))
        .stdout(progress)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(ProvisionError::Install)?;
    let mut held: Vec<String> = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        let mut reader = tokio::io::BufReader::new(stderr);
        let mut bytes = Vec::new();
        while reader
            .read_until(b'\n', &mut bytes)
            .await
            .map_err(ProvisionError::Install)?
            != 0
        {
            let line = String::from_utf8_lossy(&bytes);
            let text = line.trim_end();
            if text.trim().is_empty() {
                crate::ui::note_inline(&line);
            } else if line.starts_with(char::is_whitespace) && !held.is_empty() {
                held.push(text.to_owned());
            } else if line.starts_with(char::is_whitespace) {
                crate::ui::note_inline(&line);
            } else {
                let earlier = std::mem::replace(&mut held, vec![text.to_owned()]);
                if !earlier.is_empty() {
                    crate::ui::note_inline(format!("{}\n", earlier.join("\n")));
                }
            }
            bytes.clear();
        }
    }
    match installer_status(child.wait().await) {
        Err(ProvisionError::InstallFailed { .. }) if !held.is_empty() => {
            let reason = held
                .iter()
                .map(|line| line.trim())
                .collect::<Vec<_>>()
                .join("\n");
            Err(ProvisionError::InstallRefused { reason })
        }
        result => {
            if !held.is_empty() {
                crate::ui::note_inline(format!("{}\n", held.join("\n")));
            }
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_install_carries_the_release_mirror_overrides() {
        let arguments = [
            OsString::from("install"),
            OsString::from("--version"),
            OsString::from("0.3.4"),
        ];
        assert_eq!(
            remote_command("/tmp/b/ployzd", &arguments, true, &[]),
            "sudo '/tmp/b/ployzd' 'install' '--version' '0.3.4'"
        );
        assert_eq!(
            remote_command(
                "/tmp/b/ployzd",
                &arguments,
                true,
                &[("PLOYZ_GITHUB_URL", "https://staging.test/it's".to_owned())]
            ),
            "sudo env 'PLOYZ_GITHUB_URL=https://staging.test/it'\"'\"'s' '/tmp/b/ployzd' 'install' '--version' '0.3.4'"
        );
        assert_eq!(
            remote_command(
                "/tmp/b/ployzd",
                &arguments,
                false,
                &[("PLOYZ_FALLBACK_URL", "https://fallback.test".to_owned())]
            ),
            "env 'PLOYZ_FALLBACK_URL=https://fallback.test' '/tmp/b/ployzd' 'install' '--version' '0.3.4'"
        );
    }

    #[tokio::test]
    async fn installer_drains_non_utf8_stderr_and_keeps_the_last_nonempty_reason() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = dir.path().join("installer");
        super::setup_tests::write_executable(&daemon, b"#!/bin/sh\nprintf '\\377\\n' >&2\nhead -c 131072 /dev/zero >&2\nprintf '\\nStorage refused by this host\\n\\n' >&2\nexit 7\n");
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_installer(&daemon, None, "1.2.3", Preparation::SoftwareOnly),
        )
        .await
        .unwrap();
        assert!(
            matches!(result, Err(ProvisionError::InstallRefused { reason }) if reason == "Storage refused by this host")
        );
    }

    #[tokio::test]
    async fn installer_reason_keeps_the_headline_first_with_its_causes_below() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = dir.path().join("installer");
        super::setup_tests::write_executable(&daemon, b"#!/bin/sh\necho 'Downloading ployzd' >&2\necho \"Couldn't reach GitHub. Run the command again (it resumes)\" >&2\necho '  cause: download v1.2.3/ployzd from github.com, 4 attempts' >&2\necho '  cause: operation timed out' >&2\nexit 1\n");
        let result = run_installer(&daemon, None, "1.2.3", Preparation::SoftwareOnly).await;
        let Err(ProvisionError::InstallRefused { reason }) = result else {
            panic!("expected a refusal, got {result:?}");
        };
        assert_eq!(
            reason,
            "Couldn't reach GitHub. Run the command again (it resumes)\ncause: download v1.2.3/ployzd from github.com, 4 attempts\ncause: operation timed out"
        );
    }

    #[test]
    fn provisioning_ssh_never_asks_without_a_terminal_and_shares_options() {
        for seconds in [20u64, 17] {
            let target = RemoteTarget::new(
                Some("root@host".to_owned()),
                Some(String::new()),
                std::time::Duration::from_secs(seconds),
                HostKeys {
                    prompts: false,
                    accept_new: false,
                    accept: "ployz server add root@host --accept-new-host-key".to_owned(),
                },
            );
            let remote = Remote::from_target(&target).unwrap();
            let ssh = remote.ssh();
            let scp = remote.scp();
            for command in [&ssh, &scp] {
                let args: Vec<_> = command.get_args().collect();
                assert!(args.contains(&std::ffi::OsStr::new("BatchMode=yes")));
                assert!(
                    !args
                        .iter()
                        .any(|arg| arg.to_string_lossy().starts_with("StrictHostKeyChecking"))
                );
                for arg in crate::connect::ssh_control_args(
                    crate::connect::control_path().as_deref(),
                    crate::connect::SshMaster::Share,
                ) {
                    assert!(args.contains(&std::ffi::OsStr::new(&arg)));
                }
                assert!(
                    command
                        .get_args()
                        .any(|arg| arg == format!("ConnectTimeout={seconds}").as_str())
                );
            }
            assert!(ssh.get_args().any(|arg| arg == "-tt"));
        }
    }

    #[tokio::test]
    async fn a_failed_login_never_repeats_an_ssh_user_that_may_be_a_session_token() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join("ssh");
        super::setup_tests::write_executable(
            &ssh,
            "#!/bin/sh\necho 'SENTINEL-4601@203.0.113.7: Permission denied (publickey).' >&2\nexit 255\n",
        );
        let target = RemoteTarget::new(
            Some("SENTINEL-4601@203.0.113.7".to_owned()),
            Some(String::new()),
            std::time::Duration::from_secs(20),
            HostKeys {
                prompts: false,
                accept_new: false,
                accept: "ployz server add <DESTINATION> --accept-new-host-key".to_owned(),
            },
        );
        let mut remote = Remote::from_target(&target).unwrap();
        remote.ssh = ssh;
        let Err(error) = remote.preflight().await else {
            panic!("a refused login must fail")
        };
        assert_eq!(
            error.to_string(),
            "ssh whoami failed: <USER>@203.0.113.7: Permission denied (publickey)."
        );
        assert!(!remote.probe_command().contains("SENTINEL"));
    }

    #[test]
    fn accepting_a_new_host_key_is_explicit_and_never_takes_a_changed_one() {
        let target = RemoteTarget::new(
            Some("root@host".to_owned()),
            Some(String::new()),
            std::time::Duration::from_secs(20),
            HostKeys {
                prompts: false,
                accept_new: true,
                accept: "ployz server add root@host --accept-new-host-key".to_owned(),
            },
        );
        let remote = Remote::from_target(&target).unwrap();
        for command in [&remote.ssh(), &remote.scp()] {
            let args: Vec<_> = command.get_args().collect();
            assert!(args.contains(&std::ffi::OsStr::new("StrictHostKeyChecking=accept-new")));
        }
        let changed = remote
            .host_key_refusal("@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\nHost key verification failed.")
            .unwrap();
        assert!(matches!(changed, ProvisionError::HostKeyChanged { .. }));
        assert_eq!(
            crate::failure::Failure::from(changed).hints(),
            [Hint::Next("ssh-keygen -R 'host'".into())]
        );
    }

    #[test]
    fn an_unknown_host_key_names_the_flag_that_trusts_it() {
        let target = RemoteTarget::new(
            Some("root@host:2222".to_owned()),
            Some(String::new()),
            std::time::Duration::from_secs(20),
            HostKeys {
                prompts: false,
                accept_new: false,
                accept: "ployz server add root@host:2222 --yes --accept-new-host-key".to_owned(),
            },
        );
        let remote = Remote::from_target(&target).unwrap();
        let unknown = remote
            .host_key_refusal("No ED25519 host key is known for [host]:2222 and you have requested strict checking.\nHost key verification failed.")
            .unwrap();
        let failure = crate::failure::Failure::from(unknown);
        assert_eq!(
            failure.to_string(),
            "This computer doesn't know the SSH host key of host yet."
        );
        let hints = failure.hints();
        let [Hint::Next(next)] = hints.as_slice() else {
            panic!("{hints:?}");
        };
        assert!(next.contains("--accept-new-host-key"), "{next}");
        assert!(
            remote
                .host_key_refusal("Permission denied (publickey).")
                .is_none()
        );
    }

    #[test]
    fn shared_installer_arguments_keep_bootstrap_and_target_distinct() {
        assert_eq!(
            install_arguments(
                "1.2.3",
                Preparation::Host {
                    storage: &StoragePreparation::Zfs { device: None },
                    group_user: Some("deploy"),
                    replace_docker: true,
                },
            ),
            [
                "install",
                "--version",
                "1.2.3",
                "--storage",
                "zfs",
                "--group-user",
                "deploy",
                "--replace-docker",
            ]
            .map(OsString::from)
            .to_vec()
        );
        assert_eq!(
            install_arguments("1.2.3", Preparation::SoftwareOnly),
            ["install", "--version", "1.2.3", "--software-only"]
                .map(OsString::from)
                .to_vec()
        );
    }

    #[test]
    fn the_cleanup_command_uses_the_key_the_session_used() {
        let destination = SshDestination::parse("root@host").unwrap();
        assert_eq!(
            remove_command(
                &destination,
                Path::new("/home/me/my keys/id"),
                "/tmp/ployz-bootstrap-1"
            ),
            "ssh -i '/home/me/my keys/id' '<USER>@host' rm -rf -- '/tmp/ployz-bootstrap-1'"
        );
    }

    #[test]
    fn a_failed_setup_heads_the_error_and_the_cleanup_names_what_to_remove() {
        let remove = "ssh root@host rm -rf -- '/tmp/ployz-bootstrap-1'";
        let cases = [
            (
                ProvisionError::Install(io::ErrorKind::BrokenPipe.into()),
                "Could not run the Ployz installer; the remote bootstrap was not cleaned up.",
                vec!["broken pipe"],
            ),
            (
                ProvisionError::BootstrapIo {
                    stage: "copy the bootstrap release",
                    source: io::ErrorKind::StorageFull.into(),
                },
                "Could not copy the bootstrap release; the remote bootstrap was not cleaned up.",
                vec!["no storage space"],
            ),
            (
                ProvisionError::BootstrapVerification("bad version".into()),
                "bootstrap verification: bad version; the remote bootstrap was not cleaned up.",
                vec![],
            ),
        ];
        for (primary, headline, causes) in cases {
            let cleanup = ProvisionError::Cleanup(io::Error::other("ssh failed"));
            let failure = crate::failure::Failure::from(
                finish_remote(Err(primary), Err(cleanup), remove.into()).unwrap_err(),
            );
            assert_eq!(failure.to_string(), headline);
            assert_eq!(failure.causes(), causes, "{headline}");
            assert_eq!(failure.hints(), [Hint::Next(remove.into())], "{headline}");
            assert_eq!(
                failure.json().pointer("/details/cleanup"),
                Some(&serde_json::json!([
                    "Could not remove the remote bootstrap.",
                    "ssh failed"
                ]))
            );
        }
    }

    #[tokio::test]
    async fn local_provision_requires_root() {
        if process_is_root() {
            return;
        }
        assert!(matches!(
            provision_local(
                env!("CARGO_PKG_VERSION"),
                &StoragePreparation::None,
                &DockerConsent {
                    given: false,
                    rerun: String::new(),
                },
            )
            .await,
            Err(ProvisionError::NotRoot)
        ));
    }
}
