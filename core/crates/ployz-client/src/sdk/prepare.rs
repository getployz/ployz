//! Cloud preparation: builder eligibility, Builds, planning, and image delivery.
use crate::cluster::{Call, Deadline};
use crate::connect::ConnectError;
use ployz_core::error_chain;
use ployz_core::{
    DescribeContractRequest, MachineId, MachineName, MachineObservation, MachineTarget, RpcError,
    RpcErrorCode, op,
};
use std::time::Duration;

/// Selected builder, why it was chosen, and rejected observations, for caller-owned presentation.
#[derive(serde::Serialize)]
pub struct SelectedBuilder {
    pub machine: ployz_core::Machine,
    pub reason: BuilderReason,
    pub rejections: Vec<String>,
}

/// Why a Machine was chosen to build: evidence, never a prediction.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BuilderReason {
    /// It is the Service's Preferred Builder.
    Preferred,
    /// It is the Machine named in the Service's latest Build Receipt.
    HadCache,
    /// No Machine held the Service's build cache; builds spread across Machines.
    Spread,
    /// The cache holder is offline or no longer builds; builds spread across
    /// Machines. `name` is absent once it left the Cluster.
    CacheHolderUnavailable {
        holder: MachineId,
        name: Option<MachineName>,
    },
    /// The Service's Preferred Builder is offline or no longer builds; the
    /// Cluster chose as it would without it. `name` is absent once it left the Cluster.
    PreferredUnavailable {
        preferred: MachineId,
        name: Option<MachineName>,
    },
}

/// Where a build should go, from what the caller already knows.
#[derive(Clone, Copy, Debug, Default)]
pub struct BuildPreference {
    /// The Machine named in the Service's latest Build Receipt.
    pub cache_holder: Option<MachineId>,
    /// This build's position among its attempt's builds.
    pub build_index: usize,
    /// The Service's Preferred Builder: the Cluster's first choice, even
    /// before the cache holder.
    pub preferred: Option<MachineId>,
}

fn may_build(observed: &MachineObservation) -> bool {
    observed.invites_rpc() && observed.machine.accepts_builds
}

/// Rank the preferred Machine first, then the cache holder, then Machines that accept Builds, rotated by
/// `build_index` so an attempt's builds start on different Machines. The rest follow
/// only so their rejections are reported. Load from other attempts is not
/// considered; it waits in each Machine's queue. Each carries why it would be
/// chosen if every Machine before it can't build.
fn rank(
    visible: &[MachineObservation],
    preference: BuildPreference,
) -> Vec<(&MachineObservation, BuilderReason)> {
    let mut ranked = visible.iter().collect::<Vec<_>>();
    ranked.sort_by_key(|observed| (!may_build(observed), observed.machine.id));
    let eligible = ranked.iter().filter(|observed| may_build(observed)).count();
    if let Some(eligible) = ranked.get_mut(..eligible).filter(|slice| !slice.is_empty()) {
        let rotation = preference.build_index % eligible.len();
        eligible.rotate_left(rotation);
    }
    for first in [preference.cache_holder, preference.preferred] {
        if let Some(at) = ranked
            .iter()
            .position(|observed| Some(observed.machine.id) == first)
        {
            let chosen = ranked.remove(at);
            ranked.insert(0, chosen);
        }
    }
    let name = |id: MachineId| {
        visible
            .iter()
            .find(|observed| observed.machine.id == id)
            .map(|observed| observed.machine.name.clone())
    };
    ranked
        .into_iter()
        .map(|observed| {
            let id = observed.machine.id;
            let reason = match (preference.preferred, preference.cache_holder) {
                (Some(preferred), _) if preferred == id => BuilderReason::Preferred,
                (Some(preferred), _) => BuilderReason::PreferredUnavailable {
                    preferred,
                    name: name(preferred),
                },
                (None, None) => BuilderReason::Spread,
                (None, Some(holder)) if holder == id => BuilderReason::HadCache,
                (None, Some(holder)) => BuilderReason::CacheHolderUnavailable {
                    holder,
                    name: name(holder),
                },
            };
            (observed, reason)
        })
        .collect()
}

const UNEXPLAINED_CHECK: &str =
    "its build capability check failed. Check Docker is running on it, and upgrade Ployz there";

fn too_old(version: &str) -> String {
    format!(
        "runs Ployz {version}, which can't build a service that uses Start after, Replace entrypoint or a command list. Upgrade Ployz on it"
    )
}

#[derive(Clone, Copy, Debug)]
pub enum BuildRoute {
    Upload,
    Source { command_modes: bool },
}

/// Select the first capable observed Machine in [`rank`] order.
/// # Errors
/// Returns exhausted eligibility evidence.
pub async fn select_build_machine(
    client: &mut crate::connect::Client,
    (targets, route): (&[ployz_build::Target], BuildRoute),
    visible: &[MachineObservation],
    preference: BuildPreference,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<SelectedBuilder, ConnectError> {
    let mut reasons = Vec::new();
    let mut shown = Vec::new();
    let mut rejected = std::collections::BTreeMap::<&str, usize>::new();
    for (observed, reason) in rank(visible, preference) {
        if cancellation.is_cancelled() {
            reasons.push("Build selection cancelled".into());
            shown.push("Build selection cancelled".into());
            break;
        }
        let machine = &observed.machine;
        let outdated = matches!(
            route,
            BuildRoute::Source {
                command_modes: true
            }
        ) && !machine
            .runtime
            .claim(ployz_core::SERVICE_COMMAND_MODES_CAPABILITY)
            .may_ask();
        let category = if !observed.invites_rpc() {
            "membership unavailable"
        } else if !machine.accepts_builds {
            "builds disabled"
        } else if outdated {
            "needs upgrade"
        } else {
            "capability unverified"
        };
        let (rejection, public): (String, String) = if !observed.invites_rpc() {
            (
                format!("membership is {:?}", observed.membership),
                "is not online".into(),
            )
        } else if !machine.accepts_builds {
            (
                "does not accept Builds".into(),
                "builds are turned off".into(),
            )
        } else if outdated {
            let public = too_old(&machine.runtime.daemon_version);
            (public.clone(), public)
        } else {
            match client
                .call_shared::<op::DescribeContract>(
                    DescribeContractRequest {},
                    Call::once()
                        .to(&MachineTarget::from(&machine.id))
                        .within(Deadline::Target(Duration::from_secs(5))),
                )
                .await
                .map_err(crate::connect::rpc_error)
            {
                Ok(contract) if contract.machine_id != machine.id => (
                    format!(
                        "contract identifies a different Machine ({})",
                        contract.machine_id
                    ),
                    "answered as a different Machine".into(),
                ),
                Ok(contract)
                    if !contract.supports(match route {
                        BuildRoute::Upload => ployz_core::BUILD_CAPABILITY,
                        BuildRoute::Source { .. } => ployz_core::BUILD_SOURCE_CAPABILITY,
                    }) =>
                {
                    (
                        "does not support remote Builds".into(),
                        "lacks the Build capability".into(),
                    )
                }
                Ok(contract)
                    if matches!(
                        route,
                        BuildRoute::Source {
                            command_modes: true
                        }
                    ) && !contract.supports(ployz_core::SERVICE_COMMAND_MODES_CAPABILITY) =>
                {
                    let public = too_old(&contract.daemon_version);
                    (public.clone(), public)
                }
                Ok(_) if matches!(route, BuildRoute::Source { .. }) => {
                    return Ok(SelectedBuilder {
                        machine: machine.clone(),
                        reason,
                        rejections: reasons,
                    });
                }
                Ok(_) => match client
                    .check_build_capabilities(machine.id, targets, cancellation)
                    .await
                {
                    Ok(()) => {
                        return Ok(SelectedBuilder {
                            machine: machine.clone(),
                            reason,
                            rejections: reasons,
                        });
                    }
                    Err(error) => (
                        format!(
                            "Build capability could not be verified: {}",
                            error_chain::row(&error)
                        ),
                        // A refusal by device enforcement is no failed check: it says what it is.
                        if error.refused_by_enforcement() {
                            ployz_core::BUILD_REFUSED_BY_ENFORCEMENT
                        } else if let Some(blocker) = error.blocker() {
                            blocker.public()
                        } else {
                            UNEXPLAINED_CHECK
                        }
                        .into(),
                    ),
                },
                Err(error) => (
                    format!(
                        "Build capability could not be verified: {}",
                        error_chain::row(&error)
                    ),
                    if error.code == RpcErrorCode::Unavailable {
                        "did not answer"
                    } else {
                        UNEXPLAINED_CHECK
                    }
                    .into(),
                ),
            }
        };
        *rejected.entry(category).or_default() += 1;
        reasons.push(format!(
            "Machine {} ({}): {rejection}",
            machine.name, machine.id
        ));
        shown.push(format!(
            "Server {} ({}): {public}",
            machine.name, machine.id
        ));
    }
    if reasons.is_empty() {
        reasons.push("no Machines observed".into());
        shown.push("no Servers observed".into());
    }
    let message = format!("no eligible Build Machine: {}", reasons.join("; "));
    let details = serde_json::json!({"rejections": rejected, "reasons": shown});
    Err(ConnectError::Remote(
        RpcError::unsupported(message).with_details(details),
    ))
}

use crate::{
    build::BuiltService,
    connect::Client,
    deploy::{
        DeployError, DeployPlan,
        pipeline::{DeliveryError, ImageDelivery},
    },
};
use ployz_build::checkout::CapturedBuild;
use ployz_core::DeployIntent;
use tokio_util::sync::CancellationToken;

/// Preparation failures never imply application confirmation.
#[derive(Debug, thiserror::Error)]
pub enum PreparationError {
    #[error("The Build failed, so no Service, hook, or volume change was attempted.")]
    Build(#[from] crate::build::Error),
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error("Could not select a Build Machine.")]
    Selection(#[source] ConnectError),
    #[error(transparent)]
    Plan(#[from] DeployError),
    #[error("{0}")]
    Delivery(String),
    #[error("preparation cancelled; no application changes attempted")]
    Cancelled,
    /// These uploaded Services came without source, and their receipts' images are
    /// gone or no longer run everywhere they may be placed.
    #[error("no upload or usable image for {0:?}")]
    UploadNeeded(Vec<ployz_core::ServiceName>),
}

impl From<DeliveryError> for PreparationError {
    fn from(error: DeliveryError) -> Self {
        Self::Delivery(error.0)
    }
}

impl PreparationError {
    /// Whether a plan refusal says deploying the same thing again fails the same way.
    #[must_use]
    pub fn same_again(&self) -> bool {
        matches!(self, Self::Plan(error) if error.same_again())
    }

    /// The Server a plan refusal found short of storage.
    #[must_use]
    pub fn short_of_storage(&self) -> Option<MachineId> {
        match self {
            Self::Plan(error) => error.short_of_storage(),
            Self::Build(_)
            | Self::Connect(_)
            | Self::Selection(_)
            | Self::Delivery(_)
            | Self::Cancelled
            | Self::UploadNeeded(_) => None,
        }
    }
}

/// Caller-rendered preparation progress; no terminal or process ownership.
#[derive(serde::Serialize)]
pub enum Progress {
    Platforms(Vec<String>),
    Selected(Box<SelectedBuilder>),
    Build(ployz_build::Progress),
    Transfer,
    /// One Service's image starts going to these Machines, by name.
    Sending {
        service: ployz_core::ServiceName,
        machines: Vec<ployz_core::MachineName>,
    },
    /// One Machine received a Service's image.
    Delivered {
        image: String,
        service: ployz_core::ServiceName,
        machine_id: ployz_core::MachineId,
    },
}

impl From<ImageDelivery> for Progress {
    fn from(event: ImageDelivery) -> Self {
        match event {
            ImageDelivery::Sending { service, machines } => Self::Sending { service, machines },
            ImageDelivery::Delivered {
                image,
                service,
                machine_id,
            } => Self::Delivered {
                image,
                service,
                machine_id,
            },
        }
    }
}

/// Prepared plan with image response streams retained until its owner is dropped.
pub struct Prepared {
    pub plan: DeployPlan,
    census: crate::deploy::pipeline::CensusTail,
    builds: Vec<BuiltService>,
}

impl Prepared {
    /// Move plan, census calls and retained image owners together into a prepared/running
    /// handle.
    #[must_use]
    pub fn into_parts(
        self,
    ) -> (
        DeployPlan,
        crate::deploy::pipeline::CensusTail,
        Vec<BuiltService>,
    ) {
        (self.plan, self.census, self.builds)
    }
}

/// Build captured source, bind verified images, plan fresh destinations and deliver.
/// # Errors
/// Returns typed Build evidence, eligibility, planning, cancellation or delivery failures.
pub async fn prepare(
    client: &mut Client,
    mut intent: DeployIntent,
    build: CapturedBuild,
    reusable: &[BuiltService],
    preference: BuildPreference,
    cancellation: &CancellationToken,
    progress: impl Fn(Progress),
) -> Result<Prepared, PreparationError> {
    let builds = build_images(
        client,
        &intent,
        build,
        reusable,
        preference,
        None,
        cancellation,
        None,
        &progress,
    )
    .await?;
    crate::build::bind(&mut intent, &builds)?;
    let machines = read(cancellation, async { Ok(client.machines().await?) }).await?;
    let (plan, census) = read(cancellation, async {
        Ok(crate::deploy::pipeline::plan_namespace(client, &intent, machines.clone()).await?)
    })
    .await?;
    if !builds.is_empty() {
        progress(Progress::Transfer);
    }
    let failures = crate::deploy::pipeline::push_namespace_images(
        client,
        &builds,
        &machines,
        &plan,
        cancellation,
        &|event| progress(event.into()),
    )
    .await?;
    if cancellation.is_cancelled() {
        return Err(PreparationError::Cancelled);
    }
    if !failures.is_empty() {
        return Err(PreparationError::Delivery(format!(
            "image push failed: {}",
            failures.join("; ")
        )));
    }
    Ok(Prepared {
        plan,
        census,
        builds,
    })
}

/// Reuse still-available images, then build the remaining targets on one
/// Build Machine ranked by `preference`. `prepare` and the one-Service `Session::build` share this.
/// With `admit_by`, a Build the Machine hasn't admitted by then is withdrawn
/// ([`crate::build::Error::Withdrawn`]) before any source leaves the client.
/// # Errors
/// Returns typed Build evidence across every target, eligibility, withdrawal, or cancellation.
#[expect(
    clippy::too_many_arguments,
    reason = "prepare and the one-Service build pass separate caller-owned inputs; a bundle would only rename them"
)]
pub(super) async fn build_images(
    client: &mut Client,
    intent: &DeployIntent,
    mut build: CapturedBuild,
    reusable: &[BuiltService],
    preference: BuildPreference,
    admit_by: Option<tokio::time::Instant>,
    cancellation: &CancellationToken,
    source: Option<&ployz_build::remote::SourceBuild>,
    progress: &impl Fn(Progress),
) -> Result<Vec<BuiltService>, PreparationError> {
    // Receipts with no captured target are uploads that came without source.
    let sourceless = reusable
        .iter()
        .filter(|receipt| {
            !build
                .targets()
                .any(|target| target.name == receipt.name.as_str())
        })
        .collect::<Vec<_>>();
    if build.targets().next().is_none() && sourceless.is_empty() {
        return Ok(Vec::new());
    }
    let machines = observe_machines(client, intent, cancellation).await?;
    let mut builds = if sourceless.is_empty() {
        Vec::new()
    } else {
        reuse_without_source(
            client,
            (intent, &build),
            &machines,
            &sourceless,
            cancellation,
        )
        .await?
    };
    build
        .cover_machines(intent, &machines)
        .map_err(crate::build::Error::from)?;
    builds.extend(
        crate::build::reuse_images(
            &mut build,
            client,
            intent,
            &machines,
            reusable,
            cancellation,
        )
        .await,
    );
    let targets = build.to_targets();
    let platforms = targets
        .iter()
        .flat_map(|target| target.platforms.iter().cloned())
        .collect::<std::collections::BTreeSet<_>>();
    progress(Progress::Platforms(platforms.into_iter().collect()));
    if targets.is_empty() {
        return Ok(crate::build::with_runners(build.image_runners(), builds));
    }
    let ruled = source
        .and_then(|source| source.authority.ruled())
        .and_then(|terms| terms.rule.open().ok());
    let arrived: Vec<_> = machines
        .iter()
        .filter(|machine| !machine.unarrived())
        .filter(|machine| {
            ruled
                .as_ref()
                .is_none_or(|rule| rule.machines.contains(&machine.machine.id))
        })
        .cloned()
        .collect();
    let selected = read(cancellation, async {
        select_build_machine(
            client,
            (
                &targets,
                match source {
                    Some(source) => BuildRoute::Source {
                        command_modes: ployz_build::preparation::needs_command_modes(
                            &source.deployment,
                        ),
                    },
                    None => BuildRoute::Upload,
                },
            ),
            &arrived,
            preference,
            cancellation,
        )
        .await
        .map_err(PreparationError::Selection)
    })
    .await?;
    let id = selected.machine.id;
    progress(Progress::Selected(Box::new(selected)));
    // Await terminal evidence and cleanup; cancelling this future would erase Unknown.
    let image_runners = build.image_runners().clone();
    builds.extend(
        crate::build::execute_remote_images(
            build,
            client,
            id,
            admit_by,
            cancellation.clone(),
            source,
            |event| progress(Progress::Build(event)),
        )
        .await?,
    );
    Ok(crate::build::with_runners(&image_runners, builds))
}

/// Serve each receipt alone, as a Builder outside the Cluster would: its image must
/// still be complete on some Machine and run on every Machine its Service may be
/// placed on. Any that can't mean a new upload.
async fn reuse_without_source(
    client: &Client,
    (intent, build): (&DeployIntent, &CapturedBuild),
    machines: &[MachineObservation],
    receipts: &[&BuiltService],
    cancellation: &CancellationToken,
) -> Result<Vec<BuiltService>, PreparationError> {
    let Some(stores) = crate::build::image_stores(client, machines, cancellation).await else {
        return Err(PreparationError::Cancelled);
    };
    let mut reused: Vec<BuiltService> = Vec::new();
    let mut missing: Vec<ployz_core::ServiceName> = Vec::new();
    for receipt in receipts {
        let served = reused.iter().any(|built| built.name == receipt.name);
        if served {
            continue;
        }
        let holder = intent
            .target
            .iter()
            .find(|spec| spec.name == receipt.name)
            .and_then(|spec| {
                crate::build::place(
                    &receipt.built,
                    receipt.machine_id,
                    spec,
                    &intent.namespace,
                    machines,
                    &stores,
                )
            })
            .filter(|_| {
                let runners: Vec<_> = build.image_runners().runners_of(&receipt.name).collect();
                intent
                    .target
                    .iter()
                    .filter(|spec| runners.contains(&&spec.name))
                    .all(|spec| {
                        crate::build::runs_everywhere(
                            &receipt.built,
                            spec,
                            &intent.namespace,
                            machines,
                        )
                    })
            });
        if let Some(machine_id) = holder {
            missing.retain(|name| name != &receipt.name);
            reused.push(BuiltService {
                machine_id,
                ..(*receipt).clone()
            });
        } else if !missing.contains(&receipt.name) {
            missing.push(receipt.name.clone());
        }
    }
    if missing.is_empty() {
        Ok(reused)
    } else {
        Err(PreparationError::UploadNeeded(missing))
    }
}

/// The Machines and, when a Service mounts provisioned volumes, their storage:
/// what placement, and so the Build Platform Requirement, is read from.
pub(super) async fn observe_machines(
    client: &mut Client,
    intent: &DeployIntent,
    cancellation: &CancellationToken,
) -> Result<Vec<MachineObservation>, PreparationError> {
    let mut machines = read(cancellation, async { Ok(client.machines().await?) }).await?;
    let applied = intent.applied_names();
    if intent.target.iter().any(|spec| {
        applied.contains(&spec.name) && spec.volume_graph().has_mounted_provisioned_volume()
    }) {
        read(cancellation, async {
            client.observe_machine_storage(&mut machines).await;
            Ok(())
        })
        .await?;
    }
    Ok(machines)
}

async fn read<T>(
    cancel: &CancellationToken,
    work: impl std::future::Future<Output = Result<T, PreparationError>>,
) -> Result<T, PreparationError> {
    tokio::select! { biased; () = cancel.cancelled() => Err(PreparationError::Cancelled), result = work => result }
}
