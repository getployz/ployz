//! `volume mount`: a running Service onto another Volume its Server holds, with neither
//! Volume's data touched, and the parts of a switch `volume restore` shares.

use std::collections::BTreeSet;
use std::time::Duration;

use clap::{Arg, ArgMatches, Command};
use ployz_client::lost::Lost;
use ployz_client::patch::{
    Beside, Deployed, FirstCopies, Observed, PatchDeployError, Stand, read_live_within,
};
use ployz_core::patch::{Edit, MountedVolume, Patch};
use ployz_core::{
    ContainerPath, CopyRole, DeployEvent, DeployOutcome, DockerVolumeName,
    DockerVolumeStorageObservation, ExecutionError, FailedOperation, Hint, MachineId, Namespace,
    OperationStatus, PartialResult, ProvisionedVolumeMaximumBytes, RequestedServiceSpec, RpcError,
    RpcErrorCode, ServiceId, ServiceName, VolumeBirth, VolumeInventory, VolumeName,
};
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;

use super::super::authoring::{Authoring, Named};
use super::super::deploy::run;
use super::super::{joined, place, review};
use super::located::named;
use crate::cli::{Rerun, base, positional, value};
use crate::handlers::{Error, cancellation_on_ctrl_c, leaf_matches, runtime};
use crate::ui::{self, Answer, Done};

pub(in crate::handlers) fn mount_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Switch a Service to another Volume that exists",
    ))
    .arg(positional("volume", true).help("The Volume to switch to"))
    .arg(service_flag().required(true))
    .arg(crate::cli::yes("Switch without asking"))
}

pub(super) fn service_flag() -> Arg {
    value("service", None)
        .value_name("SERVICE[:/PATH]")
        .help("The Service to switch, with the path when it mounts several Volumes")
}

/// One Service to switch, with the Volume it is on now.
#[derive(Clone, Debug)]
pub(super) struct Switching {
    pub(super) id: ServiceId,
    pub(super) service: ServiceName,
    pub(super) on: Mounted,
    /// Whether it mounts other Volumes too, so a command names this one by path.
    several: bool,
    /// What only a Server that is gone ran of it, when no other Server runs it.
    pub(super) lost: Option<Lost>,
}

/// A Volume a Service mounts and every path it mounts it at.
#[derive(Clone, Debug)]
pub(in crate::handlers) struct Mounted {
    pub(in crate::handlers) volume: MountedVolume,
    pub(super) at: Vec<ContainerPath>,
}

impl Switching {
    /// `service`, on the Volume it mounts at `path`, or else on its only one.
    pub(super) fn at(
        (id, service): (ServiceId, &ServiceName),
        spec: &RequestedServiceSpec,
        path: Option<&ContainerPath>,
    ) -> Result<Self, Error> {
        let mounts = mounted(spec);
        let several = mounts.len() > 1;
        let paths = || {
            let paths = mounts.iter().filter_map(|mounted| mounted.at.first());
            Hint::Valid(paths.map(|at| format!("{service}:{at}")).collect())
        };
        let on = match (path, &mounts[..]) {
            (_, []) => {
                return Err(Error::conflict(format!(
                    "{service} mounts no Volume Ployz can switch."
                )));
            }
            (None, [only]) => only,
            (None, _) => {
                return Err(Error::choice_required(format!(
                    "{service} mounts several Volumes. Name the path of the one to switch."
                ))
                .hint(paths()));
            }
            (Some(path), _) => (mounts.iter())
                .find(|mounted| mounted.at.contains(path))
                .ok_or_else(|| {
                    Error::not_found(format!("{service} mounts no Volume at {path}.")).hint(paths())
                })?,
        };
        Ok(Self {
            id,
            service: service.clone(),
            on: on.clone(),
            several,
            lost: None,
        })
    }

    /// `lost`, on the Volume it mounted at `path`, or else on its only one.
    pub(super) fn lost(lost: &Lost, path: Option<&ContainerPath>) -> Result<Self, Error> {
        let at = (lost.service_id, &lost.service);
        Ok(Self {
            lost: Some(lost.clone()),
            ..Self::at(at, &lost.spec.to_requested(), path)?
        })
    }

    /// The Service `--service` names among those that run, and those only a Server that is gone
    /// ran when `authoring` read them.
    pub(super) fn typed(authoring: &Authoring, typed: &str) -> Result<Self, Error> {
        let (service, path) = match typed.split_once(":/") {
            Some((service, path)) => (
                service,
                Some(ContainerPath::parse(format!("/{path}")).map_err(Error::command)?),
            ),
            None => (typed, None),
        };
        if let Some(lost) = authoring.lost_named(service) {
            return Self::lost(lost, path.as_ref());
        }
        let nothing = Patch::empty(authoring.namespace.clone());
        match authoring.named(&authoring.base(), &nothing, service)? {
            Named::Running { id, name, specs } => match specs.first() {
                Some(spec) => Self::at((id, &name), spec, path.as_ref()),
                None => Err(Error::not_found(format!("No Service {name} runs."))),
            },
            Named::Draft(spec) => Err(Error::conflict(format!("{} doesn't run yet.", spec.name))),
        }
    }

    /// This Service on the Volume of the old copy a switch cut short still holds for it, which
    /// the next Deploy puts back first, or as it is.
    pub(super) fn began(self, authoring: &Authoring) -> Result<Self, Error> {
        match (authoring.live).handed_off(&authoring.namespace, self.id) {
            Some(old) => {
                let (service, path) = ((self.id, &self.service), self.on.at.first());
                Self::at(service, &old.to_requested(), path)
            }
            None => Ok(self),
        }
    }

    /// Name `volume` as the one it left, once no copy says that but it is on the new one: the
    /// switch and the way back both start there.
    pub(super) fn came_from(&mut self, volume: &VolumeName) {
        self.on.volume.name = logical(volume);
    }

    /// The refusal of a switch to the Volume it is on already, though no copy is in service.
    pub(super) fn not_in_service(
        &self,
        root: &ArgMatches,
        authoring: &Authoring,
    ) -> Result<Error, Error> {
        let (service, volume) = (&self.service, &self.on.volume.name);
        let namespace = &authoring.namespace;
        let next = match authoring.live.waits_for_deploy(namespace, self.id) {
            true => here(root, &["deploy"])?,
            false => {
                let service = format!("{namespace}/{service}");
                Rerun::then(root, &["service", "start", &service]).line()
            }
        };
        Ok(Error::conflict(format!(
            "{service} is on {volume}, but isn't in service. Nothing changed."
        ))
        .hint(Hint::Next(next)))
    }

    /// `--service`'s value for this Service.
    pub(super) fn flag(&self) -> String {
        match self.on.at.first() {
            Some(path) if self.several => format!("{}:{path}", self.service),
            _ => self.service.to_string(),
        }
    }

    /// The command that puts it back on the Volume it is on now.
    pub(super) fn undo(&self, root: &ArgMatches) -> Result<String, Error> {
        let (volume, service) = (self.on.volume.name.to_string(), self.flag());
        let words = ["volume", "mount", &volume, "--service", &service];
        here(root, &words)
    }
}

/// `words` as a command line in the Project and Environment this one names.
fn here(root: &ArgMatches, words: &[&str]) -> Result<String, Error> {
    let at = crate::scope::Scope::flags(leaf_matches(root))?.at();
    let project = at.project.map(|project| project.to_string());
    let environment = at.environment.map(|environment| environment.to_string());
    let mut words = words.to_vec();
    for (flag, given) in [("--project", &project), ("--env", &environment)] {
        if let Some(given) = given {
            words.extend([flag, given]);
        }
    }
    Ok(Rerun::then(root, &words).line())
}

/// Each Volume `spec` mounts that an edit can name, with its paths.
pub(in crate::handlers) fn mounted(spec: &RequestedServiceSpec) -> Vec<Mounted> {
    let mut mounts: Vec<Mounted> = Vec::new();
    for mount in spec.volume_graph().mounts() {
        let Some(volume) = MountedVolume::at(spec, &mount.target) else {
            continue;
        };
        match (mounts.iter_mut()).find(|mounted| mounted.volume == volume) {
            Some(mounted) => mounted.at.push(mount.target.clone()),
            None => mounts.push(Mounted {
                volume,
                at: vec![mount.target.clone()],
            }),
        }
    }
    mounts
}

/// The change that moves each of `services` onto `name`, a Volume born as `birth` that holds
/// up to `size`.
pub(super) fn patch(
    namespace: &Namespace,
    services: &[Switching],
    (name, size, birth): (
        &DockerVolumeName,
        ProvisionedVolumeMaximumBytes,
        &VolumeBirth,
    ),
) -> Patch {
    let mut patch = Patch::empty(namespace.clone());
    for switching in services {
        let from = &switching.on.volume;
        for target in &switching.on.at {
            let edit = Edit::Volume {
                target: target.clone(),
                from: Box::new(from.clone()),
                to: Box::new(MountedVolume {
                    name: name.clone(),
                    maximum_bytes: size,
                    labels: from.labels.clone(),
                    birth: birth.clone(),
                }),
            };
            patch.stage(switching.id, switching.service.clone(), edit);
        }
    }
    patch
}

/// The Volume a Server holds under a name, as its listing has it: the size limit it has now,
/// which the last spec to mount it may not say.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub(super) on: MachineId,
    pub(super) size: ProvisionedVolumeMaximumBytes,
    /// Where its data began, when its Server recorded it.
    pub(super) birth: Option<VolumeBirth>,
}

/// The copy of `docker` a Service could write, among what the Servers listed.
pub(super) fn held(
    listed: &PartialResult<VolumeInventory, RpcError>,
    docker: &DockerVolumeName,
) -> Option<Held> {
    listed.successes.iter().find_map(|listing| {
        let size = (listing.value.volumes.iter()).find_map(|volume| match &volume.storage {
            DockerVolumeStorageObservation::Provisioned {
                bound_bytes,
                role: None | Some(CopyRole::Writer),
                ..
            } if volume.id.name == *docker => Some(*bound_bytes),
            DockerVolumeStorageObservation::Provisioned { .. }
            | DockerVolumeStorageObservation::Plain { .. } => None,
        })?;
        Some(Held {
            on: listing.machine_id,
            size: ProvisionedVolumeMaximumBytes::new(size),
            birth: (listing.value.incarnations.iter())
                .find(|entry| entry.name == *docker)
                .and_then(|entry| entry.birth.clone()),
        })
    })
}

pub(in crate::handlers) fn mount(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let matches = leaf_matches(root);
    let volume = named(matches, "volume")?;
    let service = crate::handlers::required(matches, "service")?;
    runtime()?.block_on(async {
        let mut authoring = Authoring::open(root).await?;
        let typed = service;
        let mut switching = Switching::typed(&authoring, &typed)?;
        if switching.on.volume.name.as_str() == volume.as_str() {
            switching = switching.began(&authoring)?;
        }
        if switching.on.volume.name.as_str() == volume.as_str() {
            if !(authoring.live).serves(&authoring.namespace, switching.id) {
                return Err(switching.not_in_service(root, &authoring)?);
            }
            let service = &switching.service;
            return Ok(out.done(
                &json!({ "service": service, "volume": volume, "switched": false }),
                format!("{service} already runs on {volume}."),
            )?);
        }
        let (service, old) = (switching.service.clone(), switching.on.volume.name.clone());
        let name = logical(&volume);
        let listed = (authoring.client)
            .list_volumes(&authoring.live.machines)
            .await;
        let held = held(&listed, &authoring.namespace.volume_name(&name)).ok_or_else(|| {
            Error::not_found(format!(
                "No Server that answered holds {volume} in {}.",
                authoring.namespace
            ))
            .hint(Hint::Inspect("ployz volume ls".into()))
        })?;
        let birth = held.birth.as_ref().ok_or_else(|| {
            Error::conflict(format!(
                "{volume} can't be switched to: no Service has run on it since its Server was updated."
            ))
        })?;
        let namespace = authoring.namespace.clone();
        let onto = |switching: &Switching| {
            let services = std::slice::from_ref(switching);
            patch(&namespace, services, (&name, held.size, birth))
        };
        let mut patch = onto(&switching);
        let nothing = Beside::default();
        ployz_client::patch::preview(&mut authoring.client, &patch, &nothing)
            .await
            .map_err(|error| refused(root, error))?;
        if !matches.get_flag("yes") {
            ui::confirm(
                &format!(
                    "Switch {service} from {old} to {volume}? It stops briefly, and {old} keeps what it wrote."
                ),
                |why| {
                    Error::coded(
                        RpcErrorCode::ConfirmationRequired,
                        format!("Switching a Volume needs your yes, and {why}. Nothing changed."),
                    )
                    .hint(Rerun::again(root).switch("yes"))
                },
                "Nothing changed.",
            )?;
        }
        let signer = signer(&authoring)?;
        let cancellation = cancellation_on_ctrl_c();
        let first = FirstCopies::new();
        let mut again = false;
        let deployed = loop {
            let (progress, events) = tokio::sync::mpsc::unbounded_channel();
            let deploying = ployz_client::patch::deploy(
                &mut authoring.client,
                &patch,
                &signer,
                &cancellation,
                Some(progress),
                &first,
                &nothing,
            );
            let (deployed, ()) = tokio::join!(deploying, telling(events));
            let deployed = deployed.map_err(|error| refused(root, error))?;
            if again || !only_put_back(deployed.as_ref()) {
                break deployed;
            }
            again = true;
            authoring.live = ployz_client::patch::read_live(&mut authoring.client).await?;
            let now = Switching::typed(&authoring, &typed)?;
            if now.on.volume.name != name {
                switching = now;
                patch = onto(&switching);
            }
        };
        let short = unfinished(
            root,
            &mut authoring,
            deployed.as_ref(),
            (std::slice::from_ref(&switching), birth, held.on),
            cancellation.is_cancelled(),
        )
        .await;
        let undo = switching.undo(root)?;
        let answer = json!({
            "service": service,
            "volume": volume,
            "switched": short.is_none(),
            "undo": short.is_none().then_some([&undo]),
            "outcome": deployed.as_ref().map(|deployed| &deployed.outcome),
        });
        if let Some(error) = short {
            return Err(out.failed_after(answer, error));
        }
        let done = out.done(&answer, format!("Switched {service} to {volume}."))?;
        ui::hint(&Hint::Undo(undo));
        Ok(done)
    })
}

pub(super) fn logical(name: &VolumeName) -> DockerVolumeName {
    DockerVolumeName::parse(name.as_str()).expect("a Volume name is a Docker Volume name")
}

/// This computer's key, for a change the command line itself made: nothing staged is in it.
pub(super) fn signer(authoring: &Authoring) -> Result<ployz_core::authority::Signer, Error> {
    let nothing = Patch::empty(authoring.namespace.clone());
    let cleared = run::person_confirms(&nothing, authoring, false)?;
    run::signer(&authoring.config, &cleared)
}

pub(super) async fn telling(mut events: UnboundedReceiver<DeployEvent>) {
    let mut told = BTreeSet::new();
    while let Some(mut event) = events.recv().await {
        if let DeployEvent::Progress { rows, .. } = &mut event {
            rows.retain(
                |row| !matches!(&row.status, OperationStatus::Failed { error } if put_back(error)),
            );
        }
        run::tell(&event, &mut told);
    }
}

/// Whether a Deploy did nothing but put back what one cut short left, so that the same one
/// again does the switch.
pub(super) fn only_put_back(deployed: Option<&Deployed>) -> bool {
    matches!(
        deployed.map(|deployed| &deployed.outcome),
        Some(DeployOutcome::Failed { failed: FailedOperation::Operation { error, .. }, .. })
            if put_back(error)
    )
}

fn put_back(error: &ExecutionError) -> bool {
    matches!(error, ExecutionError::StoppedPartway { services }
        if services.iter().all(|partway| partway.failed_on.is_empty()))
}

/// A refusal in the words `ployz deploy` gives it, with the command that clears the way.
pub(super) fn refused(root: &ArgMatches, error: PatchDeployError) -> Error {
    if let PatchDeployError::Conflicts(conflicts) = &error
        && let Err(refused) = review::refuse_conflicts(conflicts)
    {
        return refused;
    }
    let end = matches!(error, PatchDeployError::AutoDeploys { .. })
        .then(|| here(root, &["github", "rule", "end"]).ok());
    let error = Error::from(error);
    match end.flatten() {
        Some(end) => error.hint(Hint::Next(end)),
        None => error,
    }
}

/// How long the last read of a switch that didn't finish takes at most.
const LAST_READ: Duration = Duration::from_secs(15);

/// Why `services` didn't all move onto the Volume born as `onto` on `machine`, or `None` when
/// they did. `stopped` is a person's Ctrl-C. A run that was cut off can't know what it left,
/// so the Servers say it.
pub(super) async fn unfinished(
    root: &ArgMatches,
    authoring: &mut Authoring,
    deployed: Option<&Deployed>,
    (services, onto, machine): (&[Switching], &VolumeBirth, MachineId),
    stopped: bool,
) -> Option<Error> {
    deployed.filter(|deployed| !run::finished_everywhere(deployed))?;
    let reading = read_live_within(&mut authoring.client, LAST_READ / 3);
    let live = tokio::time::timeout(LAST_READ, reading).await;
    let left = (live.ok().and_then(Result::ok))
        .and_then(|live| left(&live, &authoring.namespace, services, onto, machine));
    let said = stopped_short(left, services, &onto.name, stopped);
    let error = Error::coded(RpcErrorCode::Internal, said);
    Some(error.hint(Rerun::again(root)).outcome())
}

/// Where a switch left all of `services`, or `None` when they differ or a Server that could
/// tell didn't answer.
fn left(
    live: &Observed,
    namespace: &Namespace,
    services: &[Switching],
    onto: &VolumeBirth,
    machine: MachineId,
) -> Option<Stand> {
    let mut stands = (services.iter()).map(|switching| live.stand(namespace, switching.id, onto));
    let first = stands.next().filter(|_| live.answered(machine))?;
    let told = first != Stand::Down || live.complete();
    (told && stands.all(|stand| stand == first)).then_some(first)
}

/// What a person must know of a switch that didn't finish: a new copy that ran may have
/// written, and that isn't on the Volume the old one is back on.
fn stopped_short(left: Option<Stand>, services: &[Switching], to: &str, stopped: bool) -> String {
    let names: Vec<_> = services
        .iter()
        .map(|switching| &switching.service)
        .collect();
    let names = joined(&names);
    let short = format!("The switch to {to} didn't finish");
    let said = match (left, services.first()) {
        (Some(Stand::Switched), _) => {
            format!("{names} switched to {to}, but not every step finished.")
        }
        (Some(Stand::Unreached), _) => {
            format!("{names} started on {to}, but can't be reached yet.")
        }
        (Some(Stand::Back), Some(first)) => {
            let back = format!("{names} went back to {}", first.on.volume.name);
            let back = match stopped {
                true => back,
                false => format!("{short}, and {back}"),
            };
            format!("{back}. Anything written to {to} stays there.")
        }
        (Some(Stand::Down), _) => format!("{short}, and no copy of {names} runs now."),
        (Some(Stand::Back | Stand::Unsettled) | None, _) => format!("{short}."),
    };
    match stopped {
        true => format!("Stopped. {said}"),
        false => said,
    }
}

#[cfg(test)]
#[path = "switch_tests.rs"]
pub(in crate::handlers) mod tests;
