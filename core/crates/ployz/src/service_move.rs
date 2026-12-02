use std::fmt;

use ployz_core::{
    ContainerKind, ContainerObservation, CopyRotation, Machine, MachineName, MachineTarget,
    MembershipObservation, QualifiedService, Region, ReplicaRowSpec, RequestedServiceSpec,
    RpcError, RpcErrorCode, ServiceMode, ServiceSelector, ServiceSelectorError,
    ServiceVolumeReference, select_service,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::cluster::visible_machine;
use crate::connect::{Client, ConnectError};
use crate::deploy::{Approvals, Approved, CopyLifecycle, DeploySnapshot, is_active_runtime};
use crate::drain::placement::{
    self, ConvergenceClient, MachineRef, MoveFailure, Moving, OldCopyEnd, StayReason, Unconfirmed,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceMoveReport {
    pub service: QualifiedService,
    pub from: MachineRef,
    pub to: MachineRef,
    pub old: OldCopy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub avoids: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OldCopy {
    Stopped,
    Running { unconfirmed: Unconfirmed },
    In { unconfirmed: Unconfirmed },
    NotRouted { unconfirmed: Unconfirmed },
    Gone { unconfirmed: Unconfirmed },
    Unread { unconfirmed: Unconfirmed },
}

/// A Server a copy could move to, and why it can't when it can't.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MoveDestination {
    pub server: MachineRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub refused: Option<DestinationRefused>,
}

/// A Server holding a copy the Engine would move, and where that copy could go.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MoveSource {
    pub server: MachineRef,
    pub destinations: Vec<MoveDestination>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DestinationRefused {
    Here,
    Unanswered,
    Unfinished,
    SourceNeedsUpgrade,
    RoleOff,
    Down,
    Unreached,
    OutsideRows,
    OutsideRegions,
    NeedsUpgrade,
    NoRoom,
}

#[derive(Debug, thiserror::Error)]
pub enum MoveRefusal {
    #[error(transparent)]
    Service(#[from] ServiceSelectorError),
    #[error(transparent)]
    Server(RpcError),
    #[error("{service} is a system service; Ployz places it itself")]
    System { service: QualifiedService },
    #[error("{service} runs on every server; there is no copy to move")]
    Global { service: QualifiedService },
    #[error(
        "{service} mounts a volume, so its copy stays with it; move the volume instead with ployz volume move"
    )]
    Volume {
        service: QualifiedService,
        volume: ServiceVolumeReference,
        to: Option<MachineName>,
    },
    #[error(
        "{service} bind-mounts a path on {from}, so its copies stay there; deploy it without the bind mount to move it"
    )]
    BindMount {
        service: QualifiedService,
        from: MachineName,
    },
    #[error("{service} runs on {}; add {}", names(.servers), from_flags(.servers))]
    WhichCopy {
        service: QualifiedService,
        servers: Vec<MachineTarget>,
    },
    #[error("{service} has no copy on {from}; it runs on {}", names(.servers))]
    NoCopy {
        service: QualifiedService,
        from: MachineName,
        servers: Vec<MachineTarget>,
    },
    #[error("{service} already runs on {to}; name another server with --to")]
    SameServer {
        service: QualifiedService,
        to: MachineName,
    },
    #[error("{to} doesn't take services: {why}")]
    TakesNoServices { to: MachineName, why: NoServices },
    #[error(
        "{to} is in none of {service}'s replicas rows ({}); pick a server one of them admits",
        listed(.rows, "; ")
    )]
    OutsideRows {
        service: QualifiedService,
        to: MachineName,
        rows: Vec<ReplicaRowSpec>,
    },
    #[error(
        "{to} is in none of {service}'s regions ({}); pick a server in one of them",
        listed(.regions, ", ")
    )]
    OutsideRegions {
        service: QualifiedService,
        to: MachineName,
        regions: Vec<Region>,
    },
    #[error("{service} can't move now: {reason}")]
    Stays {
        service: QualifiedService,
        reason: Box<StayReason>,
    },
    #[error("{service} doesn't fit on {to}: {reason}")]
    DoesNotFit {
        service: QualifiedService,
        to: MachineName,
        reason: Box<StayReason>,
    },
    #[error("{service} did not move: {failure}")]
    Failed {
        service: QualifiedService,
        failure: Box<MoveFailure>,
    },
    #[error("Nothing moved: a signed-out ployz can't read the signatures {service} needs on {to}")]
    SignedOut {
        service: QualifiedService,
        to: MachineName,
    },
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error("Cancelled before anything moved.")]
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoServices {
    RoleOff,
    Down,
    Unreached,
}

impl fmt::Display for NoServices {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RoleOff => "its services role is off, or a drain turned it off",
            Self::Down => "it is down",
            Self::Unreached => "it isn't reachable right now",
        })
    }
}

fn names(servers: &[MachineTarget]) -> String {
    listed(servers, ", ")
}

fn listed(items: &[impl fmt::Display], separator: &str) -> String {
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(separator)
}

fn from_flags(servers: &[MachineTarget]) -> String {
    servers
        .iter()
        .map(|server| format!("--from {server}"))
        .collect::<Vec<_>>()
        .join(" or ")
}

impl From<MoveRefusal> for RpcError {
    fn from(refusal: MoveRefusal) -> Self {
        let code = match &refusal {
            MoveRefusal::Server(error) => return error.clone(),
            MoveRefusal::Service(ServiceSelectorError::NotFound { .. })
            | MoveRefusal::NoCopy { .. } => RpcErrorCode::NotFound,
            MoveRefusal::Service(ServiceSelectorError::NameAmbiguity { .. })
            | MoveRefusal::WhichCopy { .. } => RpcErrorCode::Ambiguous,
            MoveRefusal::Connect(_) | MoveRefusal::Cancelled | MoveRefusal::Failed { .. } => {
                RpcErrorCode::Unavailable
            }
            MoveRefusal::SignedOut { .. } => RpcErrorCode::Unauthenticated,
            MoveRefusal::System { .. }
            | MoveRefusal::Global { .. }
            | MoveRefusal::Volume { .. }
            | MoveRefusal::BindMount { .. }
            | MoveRefusal::SameServer { .. }
            | MoveRefusal::TakesNoServices { .. }
            | MoveRefusal::OutsideRows { .. }
            | MoveRefusal::OutsideRegions { .. }
            | MoveRefusal::Stays { .. }
            | MoveRefusal::DoesNotFit { .. } => RpcErrorCode::Conflict,
        };
        if let MoveRefusal::Connect(error) = refusal {
            return error.into();
        }
        RpcError::new(code, refusal.to_string())
    }
}

#[derive(Debug)]
pub(crate) struct Planned {
    pub(crate) copy: ContainerObservation,
    pub(crate) to: Machine,
    pub(crate) share_on_to: RequestedServiceSpec,
    pub(crate) already_in_on_to: Option<ContainerObservation>,
    pub(crate) avoids: Option<String>,
}

pub(crate) fn plan(
    snapshot: &DeploySnapshot,
    service: &ServiceSelector,
    to: &MachineTarget,
    from: Option<&MachineTarget>,
) -> Result<Planned, MoveRefusal> {
    let to = visible_machine(to, &snapshot.machines)
        .map_err(MoveRefusal::Server)?
        .clone();
    let from = from
        .map(|from| visible_machine(from, &snapshot.machines).map(|from| from.machine.clone()))
        .transpose()
        .map_err(MoveRefusal::Server)?;
    let services = ployz_core::derive_services(snapshot.containers.iter().cloned());
    let service = select_service(&services, service)?.identity.clone();
    if service.namespace.is_system() {
        return Err(MoveRefusal::System { service });
    }
    if let Some(reason) = placement::unobserved(snapshot) {
        return Err(MoveRefusal::Stays {
            service,
            reason: Box::new(reason),
        });
    }
    let Some(newest) = placement::newest(snapshot, &service).cloned() else {
        return Err(ServiceSelectorError::NotFound {
            selector: ServiceSelector::parse(service.to_string())
                .expect("a Qualified Service is a selector"),
        }
        .into());
    };
    if newest.mode == ServiceMode::Global {
        return Err(MoveRefusal::Global { service });
    }
    let copies = placement::in_rotation(snapshot, &service)
        .filter(|copy| *copy.rotation() == CopyRotation::In)
        .collect::<Vec<_>>();
    let holding = snapshot
        .machines
        .iter()
        .filter(|observed| {
            copies
                .iter()
                .any(|copy| copy.machine_id == observed.machine.id)
        })
        .map(|observed| &observed.machine)
        .collect::<Vec<_>>();
    let mut holders = holding
        .iter()
        .map(|machine| match unique_name(snapshot, machine) {
            Some(name) => {
                MachineTarget::parse(name.as_str()).expect("a Machine Name is a Machine Target")
            }
            None => MachineTarget::from(&machine.id),
        })
        .collect::<Vec<_>>();
    holders.sort_by(|left, right| left.as_str().cmp(right.as_str()));
    let unfinished = snapshot
        .containers
        .iter()
        .filter(|old| {
            old.kind == ContainerKind::ServiceContainer
                && old.identity() == service
                && match old.rotation() {
                    CopyRotation::In => is_active_runtime(&old.runtime),
                    CopyRotation::Out => true,
                    CopyRotation::Pending | CopyRotation::Held(_) => false,
                }
        })
        .filter(|old| from.as_ref().is_none_or(|from| old.machine_id == from.id))
        .filter(|old| {
            placement::promoted(snapshot, &service, old)
                .is_some_and(|new| new.machine_id == to.machine.id)
        })
        .max_by_key(|old| (old.copy_gen(), old.recency_key()))
        .cloned();
    let from = match (from, holding.as_slice(), &unfinished) {
        (Some(from), _, _) => from,
        (None, _, Some(old)) => snapshot
            .machine(old.machine_id)
            .map(|observed| observed.machine.clone())
            .expect("a copy's Server is in the snapshot"),
        (None, [only], None) => (*only).clone(),
        (None, _, None) => {
            return Err(MoveRefusal::WhichCopy {
                service,
                servers: holders,
            });
        }
    };
    if let Some(reason) = placement::stays(&newest, &MachineRef::from(&from)) {
        return Err(match reason {
            StayReason::Volume { .. } => match newest
                .volume_graph()
                .mounted_volumes()
                .find(|volume| volume.source.managed_docker_volume_name().is_some())
            {
                Some(volume) => MoveRefusal::Volume {
                    volume: volume.reference.clone(),
                    service,
                    to: unique_name(snapshot, &to.machine),
                },
                None => MoveRefusal::Stays {
                    service,
                    reason: Box::new(reason),
                },
            },
            StayReason::BindMount { .. } => MoveRefusal::BindMount {
                service,
                from: from.name,
            },
            reason @ (StayReason::Unobserved { .. }
            | StayReason::MidRollout
            | StayReason::Global
            | StayReason::NoDestination { .. }
            | StayReason::LastIn
            | StayReason::Unrecognized) => MoveRefusal::Stays {
                service,
                reason: Box::new(reason),
            },
        });
    }
    if from.id == to.machine.id {
        return Err(MoveRefusal::SameServer {
            service,
            to: to.machine.name,
        });
    }
    let shape = newest.serving_shape();
    if placement::in_rotation(snapshot, &service).any(|copy| {
        copy.resolved_spec.serving_shape() != shape
            && !placement::left_behind(snapshot, &service, &newest, copy)
    }) {
        return Err(MoveRefusal::Stays {
            service,
            reason: Box::new(StayReason::MidRollout),
        });
    }
    let Some(copy) = unfinished.or_else(|| {
        copies
            .iter()
            .filter(|copy| {
                copy.machine_id == from.id && copy.resolved_spec.serving_shape() == shape
            })
            .max_by_key(|copy| (copy.copy_gen(), copy.recency_key()))
            .map(|copy| (*copy).clone())
    }) else {
        return Err(MoveRefusal::NoCopy {
            service,
            from: from.name,
            servers: holders,
        });
    };
    if !to.machine.accepts_services {
        return Err(MoveRefusal::TakesNoServices {
            to: to.machine.name,
            why: NoServices::RoleOff,
        });
    }
    if !to.invites_rpc() {
        return Err(MoveRefusal::TakesNoServices {
            to: to.machine.name,
            why: if to.membership == MembershipObservation::Down {
                NoServices::Down
            } else {
                NoServices::Unreached
            },
        });
    }
    let requested = copy.resolved_spec.to_requested();
    let share_on_to = if requested.rows.is_empty() {
        match requested.held_on(&to.machine) {
            Some(held) => held,
            None if requested.regions.is_empty() => requested.clone(),
            None => {
                return Err(MoveRefusal::OutsideRegions {
                    service,
                    to: to.machine.name,
                    regions: requested.regions.keys().cloned().collect(),
                });
            }
        }
    } else {
        let own = requested
            .rows
            .iter()
            .find(|row| row.admits(&from) && row.admits(&to.machine));
        match own.or_else(|| requested.rows.iter().find(|row| row.admits(&to.machine))) {
            Some(row) => requested.held_to_row(row),
            None => {
                return Err(MoveRefusal::OutsideRows {
                    service,
                    to: to.machine.name,
                    rows: requested.rows.clone(),
                });
            }
        }
    };
    let already_in_on_to = placement::promoted(snapshot, &service, &copy)
        .filter(|new| new.machine_id == to.machine.id)
        .cloned();
    let avoids = requested
        .preferences
        .as_ref()
        .and_then(|preferences| preferences.avoid.as_ref())
        .filter(|avoid| {
            avoid.names(&to.machine, |name| {
                snapshot.containers.iter().any(|other| {
                    other.kind == ContainerKind::ServiceContainer
                        && other.namespace == service.namespace
                        && other.resolved_spec.name == *name
                        && other.machine_id == to.machine.id
                        && is_active_runtime(&other.runtime)
                })
            })
        })
        .map(ToString::to_string);
    Ok(Planned {
        copy,
        to: to.machine,
        share_on_to,
        already_in_on_to,
        avoids,
    })
}

fn unique_name(snapshot: &DeploySnapshot, machine: &Machine) -> Option<MachineName> {
    (!snapshot
        .machines
        .iter()
        .any(|other| other.machine.id != machine.id && other.machine.name == machine.name))
    .then(|| machine.name.clone())
}

impl Planned {
    pub(crate) fn fits(&self, snapshot: &DeploySnapshot, free: bool) -> Result<(), MoveRefusal> {
        if self.already_in_on_to.is_some() {
            return Ok(());
        }
        let mut onto = snapshot.clone();
        onto.machines
            .retain(|observed| observed.machine.id == self.to.id);
        let service = self.copy.identity();
        placement::destination(
            &self.copy.resolved_spec,
            &self.share_on_to,
            &service.namespace,
            &onto,
            free,
        )
        .map(drop)
        .map_err(|reason| MoveRefusal::DoesNotFit {
            service,
            to: self.to.name.clone(),
            reason: Box::new(reason),
        })
    }
}

impl Client {
    pub(crate) async fn check_move(
        &mut self,
        service: &ServiceSelector,
        to: &MachineTarget,
        from: Option<&MachineTarget>,
    ) -> MoveRefusal {
        let planned = async {
            let machines = self.machines().await?;
            let snapshot = self.deploy_snapshot(machines).await?;
            let planned = plan(&snapshot, service, to, from)?;
            planned.fits(&snapshot, false)?;
            Ok::<_, MoveRefusal>(planned)
        };
        match planned.await {
            Ok(planned) => MoveRefusal::SignedOut {
                service: planned.copy.identity(),
                to: planned.to.name,
            },
            Err(refusal) => refusal,
        }
    }

    /// Every Server holding a copy of `service` the Engine would move, and for each, every
    /// Server and why its copy can't go there. A Server whose Containers went unread is
    /// Down or Unreached, and while one is, no destination is offered.
    pub(crate) async fn move_choices(
        &mut self,
        service: &ServiceSelector,
        approvals: Approvals,
    ) -> Result<Vec<MoveSource>, MoveRefusal> {
        let machines = self.machines().await?;
        let snapshot = self.deploy_snapshot(machines).await?;
        let missing = unread(&snapshot);
        let mut seen = snapshot.clone();
        seen.container_failures.clear();
        seen.container_omissions.clear();
        let approved = Approved::new(self.clone(), approvals);
        let mut sources = Vec::new();
        for source in move_sources(&seen, &missing, service)? {
            let source = seen.machine(source).expect("a source is in the snapshot");
            let from = MachineTarget::from(&source.machine.id);
            let source_lacks = !self
                .readers_lacking(&seen, &[source.machine.id])
                .await
                .is_empty();
            let mut destinations = Vec::new();
            for target in &seen.machines {
                let refused = if missing.contains(&target.machine.id) {
                    Some(unread_refused(target))
                } else {
                    let to = MachineTarget::from(&target.machine.id);
                    let fits = match plan(&seen, service, &to, Some(&from)) {
                        Ok(planned) => self.fits_carried(&seen, &planned, &approved).await,
                        Err(refusal) => Err(refusal),
                    };
                    match destination_refused(fits)? {
                        None if !self
                            .readers_lacking(&seen, &[target.machine.id])
                            .await
                            .is_empty() =>
                        {
                            Some(DestinationRefused::NeedsUpgrade)
                        }
                        None if source_lacks => Some(DestinationRefused::SourceNeedsUpgrade),
                        None if !missing.is_empty() => Some(DestinationRefused::Unanswered),
                        refused => refused,
                    }
                };
                destinations.push(MoveDestination {
                    server: MachineRef::from(&target.machine),
                    refused,
                });
            }
            sources.push(MoveSource {
                server: MachineRef::from(&source.machine),
                destinations,
            });
        }
        Ok(sources)
    }

    /// What execution checks once the move is planned, before anything starts: the copy
    /// fits on its destination with the receipt it carries, and every Server reading its
    /// routes reads them batched.
    async fn preflight(
        &mut self,
        snapshot: &DeploySnapshot,
        planned: &Planned,
        approved: &Approved,
    ) -> Result<(), MoveRefusal> {
        self.fits_carried(snapshot, planned, approved).await?;
        let names = self
            .readers_lacking(snapshot, &[planned.copy.machine_id, planned.to.id])
            .await;
        if names.is_empty() {
            return Ok(());
        }
        Err(MoveRefusal::Server(
            crate::deploy::PlanError::RouteReadsUnbatched { names }.into_rpc_error(),
        ))
    }

    pub(crate) async fn move_copy(
        &mut self,
        service: &ServiceSelector,
        to: &MachineTarget,
        from: Option<&MachineTarget>,
        approvals: Approvals,
        cancellation: &CancellationToken,
    ) -> Result<ServiceMoveReport, MoveRefusal> {
        let machines = self.machines().await?;
        let snapshot = self.deploy_snapshot(machines).await?;
        let planned = plan(&snapshot, service, to, from)?;
        let mut approved = Approved::new(self.clone(), approvals);
        self.preflight(&snapshot, &planned, &approved).await?;
        if cancellation.is_cancelled() {
            return Err(MoveRefusal::Cancelled);
        }
        let service = planned.copy.identity();
        let moved = match &planned.already_in_on_to {
            Some(new) => {
                approved
                    .take_over(&snapshot, &planned.copy, new, cancellation)
                    .await
            }
            None => {
                placement::move_onto(
                    &approved,
                    &snapshot,
                    &planned.copy,
                    &planned.to.id,
                    cancellation,
                )
                .await
            }
        };
        let Moving { from, to, old } = moved.map_err(|failure| MoveRefusal::Failed {
            service: service.clone(),
            failure: Box::new(failure),
        })?;
        let old = old.await.unwrap_or_else(|_| OldCopyEnd::In {
            unconfirmed: placement::Unconfirmed::Failed {
                detail: format!("{} still counted it as the last copy serving", from.name),
            },
        });
        let finishing = planned.already_in_on_to.is_some();
        let old = match old {
            OldCopyEnd::Stopped => OldCopy::Stopped,
            OldCopyEnd::Running { unconfirmed } => OldCopy::Running { unconfirmed },
            OldCopyEnd::In { unconfirmed } if !finishing => OldCopy::In { unconfirmed },
            OldCopyEnd::In { unconfirmed } => match approved
                .inspect_container(&planned.copy.machine_id, &planned.copy.container_id)
                .await
            {
                Ok(details) => match details.container.rotation() {
                    CopyRotation::In => OldCopy::In { unconfirmed },
                    CopyRotation::Out | CopyRotation::Held(_) | CopyRotation::Pending => {
                        OldCopy::NotRouted { unconfirmed }
                    }
                },
                Err(error) if error.code == RpcErrorCode::NotFound => OldCopy::Gone { unconfirmed },
                Err(_) => OldCopy::Unread { unconfirmed },
            },
        };
        let confirmed = matches!(old, OldCopy::Stopped | OldCopy::Running { .. });
        Ok(ServiceMoveReport {
            service,
            from,
            to,
            old,
            avoids: planned.avoids.filter(|_| confirmed || !finishing),
        })
    }

    async fn fits_carried(
        &self,
        snapshot: &DeploySnapshot,
        planned: &Planned,
        approved: &Approved,
    ) -> Result<(), MoveRefusal> {
        let free = approved
            .carries_free(&planned.copy.namespace, &planned.copy.resolved_spec)
            .await;
        planned.fits(snapshot, free)
    }

    /// The names of the Servers among `ids`, and this entry, that can't read routes
    /// batched.
    async fn readers_lacking(
        &mut self,
        snapshot: &DeploySnapshot,
        ids: &[ployz_core::MachineId],
    ) -> Vec<MachineName> {
        let entry = self.entry_machine();
        let readers = snapshot
            .machines
            .iter()
            .filter(|observed| {
                ids.contains(&observed.machine.id) || Some(observed.machine.id) == entry
            })
            .map(|observed| &observed.machine);
        crate::deploy::pipeline::lacking(self, ployz_core::READ_ROUTES_BATCH_CAPABILITY, readers)
            .await
    }
}

/// The Servers whose Containers went unread.
fn unread(snapshot: &DeploySnapshot) -> std::collections::BTreeSet<ployz_core::MachineId> {
    snapshot
        .container_failures
        .iter()
        .map(|failure| failure.machine_id)
        .chain(snapshot.container_omissions.iter().copied())
        .collect()
}

fn unread_refused(observed: &ployz_core::MachineObservation) -> DestinationRefused {
    if observed.membership == MembershipObservation::Down {
        DestinationRefused::Down
    } else {
        DestinationRefused::Unreached
    }
}

/// The read Servers holding a copy of `service` a move would take: one In, or an old copy
/// a move already replaced, which a move finishes. Whether any destination answers
/// doesn't matter.
fn move_sources(
    snapshot: &DeploySnapshot,
    unread: &std::collections::BTreeSet<ployz_core::MachineId>,
    service: &ServiceSelector,
) -> Result<Vec<ployz_core::MachineId>, MoveRefusal> {
    let services = ployz_core::derive_services(snapshot.containers.iter().cloned());
    let identity = select_service(&services, service)?.identity.clone();
    let holds = |id: &ployz_core::MachineId| {
        placement::in_rotation(snapshot, &identity)
            .any(|copy| copy.machine_id == *id && *copy.rotation() == CopyRotation::In)
            || snapshot.containers.iter().any(|old| {
                old.machine_id == *id
                    && old.kind == ContainerKind::ServiceContainer
                    && old.identity() == identity
                    && match old.rotation() {
                        CopyRotation::In => is_active_runtime(&old.runtime),
                        CopyRotation::Out => true,
                        CopyRotation::Pending | CopyRotation::Held(_) => false,
                    }
                    && placement::promoted(snapshot, &identity, old).is_some()
            })
    };
    Ok(snapshot
        .machines
        .iter()
        .map(|observed| observed.machine.id)
        .filter(|id| !unread.contains(id) && holds(id))
        .collect())
}

/// Why a destination is refused, when the refusal is that Server's own; a refusal that
/// holds for every Server is the error.
fn destination_refused(
    preflight: Result<(), MoveRefusal>,
) -> Result<Option<DestinationRefused>, MoveRefusal> {
    let refused = match preflight {
        Ok(()) => return Ok(None),
        Err(MoveRefusal::SameServer { .. }) => DestinationRefused::Here,
        Err(MoveRefusal::NoCopy { .. }) => DestinationRefused::Unfinished,
        Err(MoveRefusal::TakesNoServices { why, .. }) => match why {
            NoServices::RoleOff => DestinationRefused::RoleOff,
            NoServices::Down => DestinationRefused::Down,
            NoServices::Unreached => DestinationRefused::Unreached,
        },
        Err(MoveRefusal::OutsideRows { .. }) => DestinationRefused::OutsideRows,
        Err(MoveRefusal::OutsideRegions { .. }) => DestinationRefused::OutsideRegions,
        Err(MoveRefusal::DoesNotFit {
            reason,
            service,
            to,
        }) => match *reason {
            StayReason::NoDestination { upgrade, .. } if !upgrade.is_empty() => {
                DestinationRefused::NeedsUpgrade
            }
            StayReason::NoDestination { .. } => DestinationRefused::NoRoom,
            reason @ (StayReason::Unobserved { .. }
            | StayReason::MidRollout
            | StayReason::Global
            | StayReason::BindMount { .. }
            | StayReason::Volume { .. }
            | StayReason::LastIn
            | StayReason::Unrecognized) => {
                return Err(MoveRefusal::DoesNotFit {
                    service,
                    to,
                    reason: Box::new(reason),
                });
            }
        },
        Err(
            refusal @ (MoveRefusal::Service(_)
            | MoveRefusal::Server(_)
            | MoveRefusal::System { .. }
            | MoveRefusal::Global { .. }
            | MoveRefusal::Volume { .. }
            | MoveRefusal::BindMount { .. }
            | MoveRefusal::WhichCopy { .. }
            | MoveRefusal::Stays { .. }
            | MoveRefusal::Failed { .. }
            | MoveRefusal::SignedOut { .. }
            | MoveRefusal::Connect(_)
            | MoveRefusal::Cancelled),
        ) => return Err(refusal),
    };
    Ok(Some(refused))
}

#[cfg(test)]
#[path = "service_move_tests.rs"]
mod tests;
