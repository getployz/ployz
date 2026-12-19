//! Durable, bounded Machine upgrade attempts run by transient systemd services.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use ployz_core::{
    MachineLayout, MachineRelease, MachineUpgradeAttempt, MachineUpgradeAttemptId,
    MachineUpgradeOutcome, MachineUpgradeStage, MachineVersion, ReleaseChannel,
    RequestMachineUpgradeRequest,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::{process::Command, time::timeout};

use super::{Error as InstallError, InstallPaths, ReleaseSource, compensation::UpgradeFailure};
use crate::mutation;

const RECEIPT_FILE: &str = "upgrade-attempt.json";
const WORKER_RUNTIME: &str = "15min";
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    MachineState(#[from] crate::machine::StoreError),
    /// No receipt exists for the requested attempt.
    #[error("no Machine upgrade attempt was found")]
    NotFound,
    /// A retry identity was reused with another release selector.
    #[error("Machine upgrade attempt {0} was reused with a different release")]
    AttemptConflict(MachineUpgradeAttemptId),
    /// Another installation or local mutation currently owns the Machine.
    #[error("a Machine upgrade or mutation is active")]
    Busy,
    /// The durable receipt could not be read.
    #[error("could not read the Machine upgrade receipt")]
    Read(#[source] io::Error),
    /// The durable receipt was not valid JSON for the current contract.
    #[error("could not decode the Machine upgrade receipt")]
    Decode(#[source] serde_json::Error),
    /// The durable receipt could not be atomically written.
    #[error("could not write the Machine upgrade receipt")]
    Write(#[source] io::Error),
    /// The current receipt could not be encoded.
    #[error("could not encode the Machine upgrade receipt")]
    Encode(#[source] serde_json::Error),
    /// Global activation was requested from a daemon using unsupported Machine paths.
    #[error("{0}")]
    NonstandardPaths(String),
    /// Ployz Cloud asked for a release older than the installed one.
    #[error(
        "Ployz Cloud cannot downgrade this Machine from {installed} to {target}; to downgrade, run `ployz server upgrade {target}` with `--context` from your computer"
    )]
    Downgrade {
        installed: MachineVersion,
        target: MachineVersion,
    },
    /// An Operator named an exact release that neither Release Channel resolves to.
    #[error(
        "{capability} needs Full access: neither `stable` nor `beta` resolves to {target} on this Machine; run `ployz server upgrade {target}` over SSH or from an approved device",
        capability = ployz_core::UPGRADE_EXACT_CAPABILITY
    )]
    OffChannel { target: MachineVersion },
    /// The requested release could not be parsed or resolved.
    #[error("could not resolve the Machine release")]
    Resolve(#[source] InstallError),
    /// The system manager rejected or did not confirm worker launch.
    #[error("launch Machine upgrade worker: {0}")]
    Launch(String),
    /// The worker process or unit could not be queried.
    #[error("could not inspect the Machine upgrade worker")]
    InspectWorker(#[source] io::Error),
    /// `systemctl` returned evidence that did not prove either a running or stopped worker.
    #[error("inspect Machine upgrade worker: {0}")]
    WorkerEvidence(String),
    /// The worker identity does not match the current nonterminal receipt.
    #[error("Machine upgrade worker does not own active attempt {0}")]
    NotActive(MachineUpgradeAttemptId),
    /// The attempt failed; its text is the recorded failure, including any restore outcome.
    #[error("Machine upgrade failed")]
    Upgrade(#[source] UpgradeFailure),
    /// Machine mutation ownership could not be claimed or inspected.
    #[error(transparent)]
    Admission(#[from] mutation::Error),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct StoredAttempt {
    requested: MachineRelease,
    attempt: MachineUpgradeAttempt,
}

/// Return the attempt this request already started, reconciled as [`latest`] does, so a
/// resend after the worker died reads `Interrupted` rather than its last stored stage. Needs
/// no installation ownership, so a lost reply is recovered while the worker holds the lock.
pub(crate) async fn replay(
    request: &RequestMachineUpgradeRequest,
    data_dir: &Path,
    run_dir: &Path,
) -> Result<Option<MachineUpgradeAttempt>, Error> {
    super::release::check_request(&request.release).map_err(Error::Resolve)?;
    let Some(stored) = read_optional(data_dir)? else {
        return Ok(None);
    };
    if stored.attempt.attempt_id != request.attempt_id {
        return Ok(None);
    }
    if stored.requested != request.release {
        return Err(Error::AttemptConflict(request.attempt_id));
    }
    settle(stored, data_dir, run_dir).await.map(Some)
}

/// Read the latest attempt, turning a stopped worker without terminal evidence into
/// interruption.
pub(crate) async fn latest(
    data_dir: &Path,
    run_dir: &Path,
) -> Result<Option<MachineUpgradeAttempt>, Error> {
    let Some(stored) = read_optional(data_dir)? else {
        return Ok(None);
    };
    settle(stored, data_dir, run_dir).await.map(Some)
}

/// Whether an upgrade request may install a release older than the installed one.
///
/// An older release can carry fixed vulnerabilities, so only a direct connection
/// (local socket or SSH) may downgrade; Ployz Cloud is refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Downgrade {
    Allowed,
    Refused,
}

impl Downgrade {
    fn admit(
        self,
        installed: Option<&MachineVersion>,
        target: &MachineVersion,
    ) -> Result<(), Error> {
        match installed {
            Some(installed) if self == Self::Refused && target < installed => {
                Err(Error::Downgrade {
                    installed: installed.clone(),
                    target: target.clone(),
                })
            }
            _ => Ok(()),
        }
    }
}

/// Which releases a request may name, by who asks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReleaseChoice {
    /// A Full caller: any published release.
    AnyRelease,
    /// An Operator: a channel, or an exact version either channel resolves to now.
    ChannelResolved,
}

impl ReleaseChoice {
    async fn admit(
        self,
        requested: &MachineRelease,
        target: &MachineVersion,
        source: &ReleaseSource,
        installed: Option<&MachineVersion>,
    ) -> Result<(), Error> {
        let named = ReleaseChannel::of(requested);
        match self {
            Self::AnyRelease => Ok(()),
            Self::ChannelResolved if named.is_some() => Ok(()),
            Self::ChannelResolved => {
                for channel in [ReleaseChannel::Stable, ReleaseChannel::Beta] {
                    if resolves_to(channel, target, source, installed).await {
                        return Ok(());
                    }
                }
                Err(Error::OffChannel {
                    target: target.clone(),
                })
            }
        }
    }
}

async fn resolves_to(
    channel: ReleaseChannel,
    target: &MachineVersion,
    source: &ReleaseSource,
    installed: Option<&MachineVersion>,
) -> bool {
    super::release::resolve_release(&channel.into(), source, installed)
        .await
        .is_ok_and(|resolved| resolved == *target)
}

/// Own acceptance and worker launch independently of the requesting client's lifetime.
/// Dropping the returned future only stops waiting; the task retains exclusive admission.
pub(crate) fn request(
    request: RequestMachineUpgradeRequest,
    downgrade: Downgrade,
    choice: ReleaseChoice,
    data_dir: PathBuf,
    run_dir: PathBuf,
    guard: mutation::InstallationGuard,
) -> impl Future<Output = Result<MachineUpgradeAttempt, Error>> {
    let task = tokio::spawn(async move {
        let _guard = guard;
        request_locked(request, downgrade, choice, &data_dir, &run_dir).await
    });
    async move {
        task.await.map_err(|error| {
            Error::Launch(format!(
                "upgrade acceptance task failed: {error}",
                error = ployz_core::error_chain::inline(&error),
            ))
        })?
    }
}

async fn request_locked(
    request: RequestMachineUpgradeRequest,
    downgrade: Downgrade,
    choice: ReleaseChoice,
    data_dir: &Path,
    run_dir: &Path,
) -> Result<MachineUpgradeAttempt, Error> {
    let installed = super::release::installed_release(&InstallPaths::system(data_dir, run_dir))
        .await
        .map_err(Error::Resolve)?;
    let admission = mutation::MutationGate::new(run_dir, data_dir);
    if let Some(mut stored) = read_optional(data_dir)? {
        if stored.attempt.attempt_id == request.attempt_id {
            if stored.requested != request.release {
                return Err(Error::AttemptConflict(request.attempt_id));
            }
            reconcile_locked(&admission, data_dir, &mut stored).await?;
            return Ok(stored.attempt);
        }
        reconcile_locked(&admission, data_dir, &mut stored).await?;
        if !stored.attempt.is_terminal() {
            return Err(Error::Busy);
        }
    }

    if admission.active()? {
        return Err(Error::Busy);
    }
    let target = super::release::resolve_release(
        &request.release,
        &ReleaseSource::Published,
        installed.as_ref(),
    )
    .await
    .map_err(Error::Resolve)?;
    choice
        .admit(
            &request.release,
            &target,
            &ReleaseSource::Published,
            installed.as_ref(),
        )
        .await?;
    downgrade.admit(installed.as_ref(), &target)?;
    if already_installed(&request.release, installed.as_ref(), &target) {
        // Nothing to install or restart: the attempt settles on its first reply.
        let stored = StoredAttempt {
            requested: request.release,
            attempt: MachineUpgradeAttempt {
                attempt_id: request.attempt_id,
                target: target.clone(),
                outcome: MachineUpgradeOutcome::Succeeded { version: target },
            },
        };
        write(data_dir, &stored)?;
        return Ok(stored.attempt);
    }
    let mut stored = StoredAttempt {
        requested: request.release,
        attempt: MachineUpgradeAttempt {
            attempt_id: request.attempt_id,
            target,
            outcome: MachineUpgradeOutcome::Accepted,
        },
    };
    write(data_dir, &stored)?;
    admission.mark_active(request.attempt_id.as_str())?;

    if let Err(error) = launch_worker(request.attempt_id, data_dir, run_dir).await {
        stored.attempt.outcome = MachineUpgradeOutcome::Failed {
            stage: MachineUpgradeStage::Launching,
            error: ployz_core::error_chain::inline(&error),
        };
        write(data_dir, &stored)?;
        admission.clear_active(request.attempt_id.as_str())?;
    }
    Ok(stored.attempt)
}

/// A channel resolved to the release this Machine already runs, since a channel never
/// moves it backwards. An exact version reinstalls on request.
fn already_installed(
    requested: &MachineRelease,
    installed: Option<&MachineVersion>,
    target: &MachineVersion,
) -> bool {
    !matches!(requested, MachineRelease::Exact(_)) && installed == Some(target)
}

async fn settle(
    mut stored: StoredAttempt,
    data_dir: &Path,
    run_dir: &Path,
) -> Result<MachineUpgradeAttempt, Error> {
    let admission = mutation::MutationGate::new(run_dir, data_dir);
    if stored.attempt.is_terminal() {
        match admission.try_installation() {
            Ok(_guard) => admission.clear_active(stored.attempt.attempt_id.as_str())?,
            Err(mutation::Error::Busy) => {}
            Err(error) => return Err(error.into()),
        }
        return Ok(stored.attempt);
    }
    if worker_state(stored.attempt.attempt_id).await? == WorkerState::Active {
        return Ok(stored.attempt);
    }
    let _guard = match admission.try_installation() {
        Ok(guard) => guard,
        Err(mutation::Error::Busy) => return Ok(stored.attempt),
        Err(error) => return Err(error.into()),
    };
    stored = read(data_dir)?;
    reconcile_locked(&admission, data_dir, &mut stored).await?;
    Ok(stored.attempt)
}

/// Run the accepted attempt from the transient systemd service.
///
/// # Errors
///
/// Returns an ownership, receipt, installation, or durable result error when the worker cannot
/// complete and record the accepted attempt.
pub async fn run_worker(
    attempt_id: MachineUpgradeAttemptId,
    data_dir: &Path,
    run_dir: &Path,
) -> Result<(), Error> {
    super::require_standard_machine_paths(data_dir, &MachineLayout::socket_in(run_dir))
        .map_err(Error::NonstandardPaths)?;
    work(
        &ReleaseSource::Published,
        &InstallPaths::system(data_dir, run_dir),
        attempt_id,
    )
    .await
}

async fn work(
    source: &ReleaseSource,
    paths: &InstallPaths,
    attempt_id: MachineUpgradeAttemptId,
) -> Result<(), Error> {
    let data_dir = paths.layout.data_dir();
    let admission = mutation::MutationGate::new(paths.layout.run_dir(), data_dir);
    let guard = admission.lock_installation()?;
    crate::machine::LocalMachineStore::check_data_dir(data_dir)?;
    let mut stored = read(data_dir)?;
    if stored.attempt.attempt_id != attempt_id || stored.attempt.is_terminal() {
        return Err(Error::NotActive(attempt_id));
    }
    super::release::check_request(&stored.requested).map_err(Error::Resolve)?;
    super::release::check_version(&stored.attempt.target).map_err(Error::Resolve)?;
    let installed = super::release::installed_release(paths)
        .await
        .map_err(Error::Resolve)?;
    let target = stored.attempt.target.clone();
    let mut stage = MachineUpgradeStage::Preparing;
    stored.attempt.outcome = MachineUpgradeOutcome::Running {
        stage: stage.clone(),
    };
    write(data_dir, &stored)?;

    let result = super::compensation::install_or_compensate(
        source,
        paths,
        &guard,
        installed,
        &target,
        |install_stage| {
            stage = install_stage;
            stored.attempt.outcome = MachineUpgradeOutcome::Running {
                stage: stage.clone(),
            };
            write(data_dir, &stored).map_err(|error| InstallError::Io {
                stage: "record Machine upgrade progress",
                source: io::Error::other(error),
            })
        },
    )
    .await;

    stored.attempt.outcome = match &result {
        Ok(()) => MachineUpgradeOutcome::Succeeded { version: target },
        Err(error) => MachineUpgradeOutcome::Failed {
            stage,
            error: ployz_core::error_chain::inline(error),
        },
    };
    write(data_dir, &stored)?;
    admission.clear_active(attempt_id.as_str())?;
    result.map_err(Error::Upgrade)
}

/// Record that a Service did not start again after `attempt` succeeded. While another
/// process holds the installation lock, the attempt reads as still settling and nothing is
/// written.
pub(crate) fn record_services_down(
    data_dir: &Path,
    run_dir: &Path,
    attempt: MachineUpgradeAttempt,
    error: String,
) -> Result<MachineUpgradeAttempt, Error> {
    let _guard = match mutation::MutationGate::new(run_dir, data_dir).try_installation() {
        Ok(guard) => guard,
        Err(mutation::Error::Busy) => {
            return Ok(MachineUpgradeAttempt {
                outcome: MachineUpgradeOutcome::Running {
                    stage: MachineUpgradeStage::Readiness,
                },
                ..attempt
            });
        }
        Err(error) => return Err(error.into()),
    };
    let mut stored = read(data_dir)?;
    if stored.attempt != attempt {
        return Ok(stored.attempt);
    }
    stored.attempt.outcome = MachineUpgradeOutcome::Failed {
        stage: MachineUpgradeStage::Readiness,
        error,
    };
    write(data_dir, &stored)?;
    Ok(stored.attempt)
}

/// Reconcile a retained receipt before serving requests after daemon restart.
pub async fn reconcile(data_dir: &Path, run_dir: &Path) -> Result<(), Error> {
    latest(data_dir, run_dir).await.map(drop)
}

pub(super) async fn reconcile_for_install(
    admission: &mutation::MutationGate,
    data_dir: &Path,
) -> Result<(), Error> {
    let Some(mut stored) = read_optional(data_dir)? else {
        return if admission.active()? {
            Err(Error::Busy)
        } else {
            Ok(())
        };
    };
    reconcile_locked(admission, data_dir, &mut stored).await?;
    if stored.attempt.is_terminal() {
        Ok(())
    } else {
        Err(Error::Busy)
    }
}

async fn reconcile_locked(
    admission: &mutation::MutationGate,
    data_dir: &Path,
    stored: &mut StoredAttempt,
) -> Result<(), Error> {
    if stored.attempt.is_terminal() {
        admission.clear_active(stored.attempt.attempt_id.as_str())?;
        return Ok(());
    }
    if worker_state(stored.attempt.attempt_id).await? == WorkerState::Active {
        return Ok(());
    }
    let stage = match &stored.attempt.outcome {
        MachineUpgradeOutcome::Accepted => MachineUpgradeStage::Launching,
        MachineUpgradeOutcome::Running { stage } => stage.clone(),
        MachineUpgradeOutcome::Succeeded { .. }
        | MachineUpgradeOutcome::Failed { .. }
        | MachineUpgradeOutcome::Interrupted { .. } => return Ok(()),
    };
    stored.attempt.outcome = MachineUpgradeOutcome::Interrupted { stage };
    write(data_dir, stored)?;
    admission.clear_active(stored.attempt.attempt_id.as_str())?;
    Ok(())
}

/// The executable that runs the worker. A daemon whose binary was replaced on disk sees
/// `/proc/self/exe` as `... (deleted)`; it then runs the installed daemon instead, but only
/// once that binary reports a version on this release line, so a binary from another line
/// never drives this Machine's upgrade.
async fn resolve_worker_executable(
    current: PathBuf,
    paths: &InstallPaths,
) -> Result<PathBuf, Error> {
    if current.is_file() {
        return Ok(current);
    }
    let installed = paths.daemon();
    match super::release::installed_release(paths).await {
        Ok(Some(_)) => Ok(installed),
        Ok(None) => Ok(current),
        Err(error) => Err(Error::Launch(format!(
            "this daemon's executable was replaced, and {} cannot run the upgrade: {}",
            installed.display(),
            ployz_core::error_chain::inline(&error)
        ))),
    }
}

async fn launch_worker(
    attempt_id: MachineUpgradeAttemptId,
    data_dir: &Path,
    run_dir: &Path,
) -> Result<(), Error> {
    let current = env::current_exe().map_err(Error::InspectWorker)?;
    let executable =
        resolve_worker_executable(current, &InstallPaths::system(data_dir, run_dir)).await?;
    let unit = unit_name(attempt_id);
    let writable = format!(
        "ReadWritePaths=/usr/local/bin /etc/systemd/system {} {}",
        data_dir.display(),
        run_dir.display()
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "LAUNCH_TIMEOUT, and kill_on_drop past it; the worker it starts runs under RuntimeMaxSec"
    )]
    let mut command = Command::new("systemd-run");
    command
        .arg(format!("--unit={unit}"))
        .args(["--collect", "--quiet"])
        .arg("--property=Type=exec")
        .arg(format!("--property=RuntimeMaxSec={WORKER_RUNTIME}"))
        .arg("--property=TimeoutStopSec=15s")
        .arg("--property=KillMode=control-group")
        .arg("--property=NoNewPrivileges=yes")
        .arg("--property=ProtectSystem=full")
        .arg("--property=ProtectHome=yes")
        .arg("--property=ProtectControlGroups=yes")
        .arg("--property=ProtectKernelTunables=yes")
        .arg("--property=PrivateTmp=yes")
        .arg("--property=RestrictNamespaces=yes")
        .arg("--property=RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX")
        .arg(format!("--property={writable}"))
        .args(
            ployz_core::release_mirror_overrides()
                .into_iter()
                .map(|(name, url)| format!("--setenv={name}={url}")),
        )
        .arg(executable)
        .arg("--data-dir")
        .arg(data_dir)
        .arg("--socket")
        .arg(run_dir.join("ployz.sock"))
        .arg("upgrade-worker")
        .arg("--attempt")
        .arg(attempt_id.as_str())
        .kill_on_drop(true);
    let output = timeout(LAUNCH_TIMEOUT, command.output())
        .await
        .map_err(|_| {
            Error::Launch(format!(
                "systemd-run timed out after {}s",
                LAUNCH_TIMEOUT.as_secs()
            ))
        })?
        .map_err(Error::InspectWorker)?;
    if output.status.success() {
        Ok(())
    } else {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(Error::Launch(if detail.is_empty() {
            format!("systemd-run exited with {}", output.status)
        } else {
            detail
        }))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorkerState {
    Active,
    Stopped,
}

async fn worker_state(attempt_id: MachineUpgradeAttemptId) -> Result<WorkerState, Error> {
    #[expect(
        clippy::disallowed_methods,
        reason = "systemctl show is one D-Bus call, which systemctl times out after 25s"
    )]
    let output = Command::new("systemctl")
        .args([
            "show",
            "--property=LoadState",
            "--property=ActiveState",
            &unit_name(attempt_id),
        ])
        .output()
        .await
        .map_err(Error::InspectWorker)?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(Error::WorkerEvidence(if detail.is_empty() {
            format!("systemctl show exited with {}", output.status)
        } else {
            format!("systemctl show exited with {}: {detail}", output.status)
        }));
    }
    let properties = String::from_utf8(output.stdout)
        .map_err(|_| Error::WorkerEvidence("systemctl show returned non-UTF-8 output".into()))?;
    let mut load = None;
    let mut active = None;
    for line in properties.lines() {
        if let Some(value) = line.strip_prefix("LoadState=") {
            if load.replace(value).is_some() {
                return Err(Error::WorkerEvidence(
                    "systemctl show repeated LoadState".into(),
                ));
            }
        } else if let Some(value) = line.strip_prefix("ActiveState=")
            && active.replace(value).is_some()
        {
            return Err(Error::WorkerEvidence(
                "systemctl show repeated ActiveState".into(),
            ));
        }
    }
    if load == Some("not-found") {
        return Ok(WorkerState::Stopped);
    }
    match active {
        Some(
            "active" | "activating" | "reloading" | "deactivating" | "maintenance" | "refreshing",
        ) => Ok(WorkerState::Active),
        Some("inactive" | "failed") => Ok(WorkerState::Stopped),
        _ => Err(Error::WorkerEvidence(format!(
            "systemctl show returned no recognized state: {}",
            properties.trim().escape_debug()
        ))),
    }
}

fn unit_name(attempt_id: MachineUpgradeAttemptId) -> String {
    format!("ployz-upgrade-{attempt_id}.service")
}

fn read(data_dir: &Path) -> Result<StoredAttempt, Error> {
    read_optional(data_dir)?.ok_or(Error::NotFound)
}

fn read_optional(data_dir: &Path) -> Result<Option<StoredAttempt>, Error> {
    let bytes = match fs::read(data_dir.join(RECEIPT_FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::Read(error)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(Error::Decode)
}

fn write(data_dir: &Path, stored: &StoredAttempt) -> Result<(), Error> {
    fs::create_dir_all(data_dir).map_err(Error::Write)?;
    let bytes = serde_json::to_vec(stored).map_err(Error::Encode)?;
    crate::filesystem::atomic_write(&data_dir.join(RECEIPT_FILE), &bytes, 0o600)
        .map_err(Error::Write)
}

#[cfg(test)]
mod tests;
