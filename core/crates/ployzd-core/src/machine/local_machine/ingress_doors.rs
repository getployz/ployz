//! Placing this Server's Ingress doors: the holder that owns the Ingress Proxy's
//! network namespace and host ports, the Caddy that joins it, and, while the Tunnel
//! Door is open, the Tunnel Origin on its own bridge and the connector that joins it.
//!
//! A change reads what Docker has, plans the whole change, then carries it out one
//! stage at a time. Every door it replaces is stopped first and removed only once the
//! new doors run, so a replacement that fails leaves the old ones to start again.

use ployz_core::{
    Ciphertext, ContainerId, ContainerKind, ContainerRuntimeObservation, DoorChange, DoorOutcome,
    IngressDoor, IngressDoors, IngressDoorsFailure, IngressDoorsSet, IngressPorts, IngressStage,
    Namespace, PlatformPurpose, ResolvedServiceSpec, RpcError, RpcErrorCode,
    SetIngressDoorsRequest, tunnel_sealed_token,
};
use zeroize::Zeroizing;

use super::reserved::{self, Effects, Gate, Placed, Retiree, Step, newest, retirees, usable};
use super::{Error, LocalMachine, turns::ExclusiveTurn};
use crate::docker::{ContainerRuntime, Door, DoorEntry, same_creation};
use crate::images::{DoorSpecs, TunnelSpecs};
use crate::machine::{Declared, LocalMachineRecord};

/// The Cluster's Doors as this Server's retained facts declare them. Missing, cleared
/// and unreadable stay apart, and only a declaration that names a Door opens it, apart
/// from the Public Door while nothing is declared yet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum DoorsDeclared {
    Missing,
    Cleared,
    Set(IngressDoors),
    /// Conflicting declarations, or one naming a Door this release doesn't know.
    Unreadable,
}

impl DoorsDeclared {
    pub(super) fn of(record: &LocalMachineRecord) -> Self {
        match record.cluster_doors() {
            Ok(Declared::Missing) => Self::Missing,
            Ok(Declared::Cleared) => Self::Cleared,
            Ok(Declared::Set(doors)) if doors.is_known() => Self::Set(doors),
            Ok(Declared::Set(doors)) => {
                tracing::warn!(declared = ?doors.names(), "the Cluster declares a Door this release doesn't know");
                Self::Unreadable
            }
            Err(error) => {
                tracing::warn!(%error, "could not read one agreed set of the Cluster's Doors");
                Self::Unreadable
            }
        }
    }

    /// Whether a client that knows only the Public Door follows this declaration. Such a
    /// client opens the Public Door, so only a declaration of exactly that admits it.
    pub(super) fn public_follows(&self) -> bool {
        matches!(self, Self::Set(doors) if doors.is_public_only())
    }

    /// Whether this declaration lets `door` open here. A Cluster that declares nothing yet
    /// opens only the Public Door, as a Cluster founded open starts: every path that opens
    /// the Tunnel Door declares it first.
    fn opens(&self, door: IngressDoor) -> bool {
        match self {
            Self::Set(doors) => doors.has(door),
            Self::Missing => door == IngressDoor::Public,
            Self::Cleared | Self::Unreadable => false,
        }
    }
}

/// Refuse a change that opens a Door while this Server can't take traffic, after the
/// Cluster's Doors were withdrawn or while they conflict, or that opens a Door the
/// declaration doesn't name. A Door already `open` here may stay open, so a switch can
/// keep the Public Door beside the Tunnel Door until every Server's connector runs.
/// Closing every Door narrows access, so it always proceeds.
fn admit_change(
    doors: &IngressDoors,
    open: &IngressDoors,
    declared: &DoorsDeclared,
    routable: bool,
) -> Result<(), Error> {
    if !doors.is_known() {
        return Err(Error::UnsupportedDoors);
    }
    if doors == &IngressDoors::closed() {
        return Ok(());
    }
    if !routable {
        return Err(Error::Unavailable(
            "This Server is disputed or cut off from the Cluster, so it opens no Door.",
        ));
    }
    match declared {
        DoorsDeclared::Unreadable => {
            return Err(Error::Unavailable(
                "This Server can't read one agreed set of the Cluster's Doors, so it opens none.",
            ));
        }
        DoorsDeclared::Cleared => {
            return Err(Error::Unavailable(
                "The Cluster's Doors were withdrawn, so this Server opens none until they are set again.",
            ));
        }
        DoorsDeclared::Missing | DoorsDeclared::Set(_) => {}
    }
    match doors
        .0
        .iter()
        .find(|door| !open.has(**door) && !declared.opens(**door))
    {
        Some(door) => Err(Error::DoorNotDeclared(*door)),
        None => Ok(()),
    }
}

fn routable(record: &LocalMachineRecord) -> bool {
    let own = record.id();
    !record.unroutable_members().any(|id| id == own)
}

/// An opened tunnel token, written for the connector under the turn.
type TunnelToken = Zeroizing<Vec<u8>>;

#[derive(Clone, Debug, Eq, PartialEq)]
struct TunnelPlan {
    origin: Step,
    connector: Step,
}

/// The whole change, decided before any effect.
#[derive(Clone, Debug, Eq, PartialEq)]
struct DoorPlan {
    /// Connectors that are not the canonical one, or every one when the Tunnel Door closes.
    retire_tunnels: Vec<Retiree>,
    /// Tunnel Origins, Caddys, then holders that are not the canonical one, in stop order.
    retire_owners: Vec<Retiree>,
    holder: Step,
    proxy: Step,
    /// `None` while the Tunnel Door is closed.
    tunnel: Option<TunnelPlan>,
}

impl DoorPlan {
    /// Every door the plan replaces, in stop order: each connector before any Tunnel
    /// Origin, and each Caddy before any holder, so none is left in a network that goes.
    fn retirees(&self) -> impl Iterator<Item = &Retiree> {
        self.retire_tunnels.iter().chain(&self.retire_owners)
    }

    /// Whether the plan stops a connector and opens none.
    fn closes_tunnel(&self) -> bool {
        self.tunnel.is_none() && !self.retire_tunnels.is_empty()
    }

    fn creates_at(&self, stage: IngressStage) -> bool {
        match stage {
            IngressStage::Holder => true,
            IngressStage::Proxy => matches!(self.proxy, Step::Create(_)),
            IngressStage::Tunnel => self.tunnel.as_ref().is_some_and(|tunnel| {
                matches!(tunnel.origin, Step::Create(_))
                    || matches!(tunnel.connector, Step::Create(_))
            }),
            IngressStage::Unrecognized => false,
        }
    }
}

impl Placed for DoorEntry {
    fn id(&self) -> ContainerId {
        self.facts.id
    }

    fn runtime(&self) -> &ContainerRuntimeObservation {
        &self.facts.runtime
    }

    fn created_at(&self) -> i64 {
        self.facts.created_at
    }

    fn was_running(&self) -> bool {
        !self.facts.at_rest()
    }
}

fn plan_doors(inventory: &[DoorEntry], specs: &DoorSpecs) -> DoorPlan {
    let of = |door: Door| {
        inventory
            .iter()
            .filter(|entry| entry.facts.door == door)
            .collect::<Vec<_>>()
    };
    let holders = of(Door::Holder);
    let (holder_step, holder) = plan_owner(&holders, &specs.holder);
    let caddys = of(Door::Proxy);
    let (proxy, retire_caddys) = joined_step(holder, &holder_step, &caddys, &specs.proxy);

    let origins = of(Door::TunnelOrigin);
    let tunnels = of(Door::Tunnel);
    let (tunnel, retire_origins, retire_tunnels) = match &specs.tunnel {
        Some(pair) => {
            let (origin_step, origin) = plan_owner(&origins, &pair.origin);
            let (connector, retire_tunnels) =
                joined_step(origin, &origin_step, &tunnels, &pair.connector);
            (
                Some(TunnelPlan {
                    origin: origin_step,
                    connector,
                }),
                retirees(origins.iter().copied(), origin.map(Placed::id)),
                retire_tunnels,
            )
        }
        None => (
            None,
            retirees(origins.iter().copied(), None),
            retirees(tunnels.iter().copied(), None),
        ),
    };
    let mut retire_owners = retire_origins;
    retire_owners.extend(retire_caddys);
    retire_owners.extend(retirees(holders.iter().copied(), holder.map(Placed::id)));
    DoorPlan {
        retire_tunnels,
        retire_owners,
        holder: holder_step,
        proxy,
        tunnel,
    }
}

/// The newest of `entries` created from `spec` that `placed` accepts.
fn canonical<'entry>(
    entries: &[&'entry DoorEntry],
    spec: &ResolvedServiceSpec,
    placed: impl Fn(&DoorEntry) -> bool,
) -> Option<&'entry DoorEntry> {
    newest(entries.iter().copied().filter(|entry| {
        usable(*entry)
            && placed(entry)
            && same_creation(
                &entry.observation,
                &Namespace::system(),
                ContainerKind::ServiceContainer,
                spec,
            )
    }))
}

/// The step for a door others join, and the canonical one it keeps.
fn plan_owner<'entry>(
    entries: &[&'entry DoorEntry],
    spec: &ResolvedServiceSpec,
) -> (Step, Option<&'entry DoorEntry>) {
    let kept = canonical(entries, spec, |_| true);
    (reserved::step(kept, entries.iter().copied()), kept)
}

/// The step for a door that joins `owner`'s network, and the entries it retires. One
/// that runs in a network its owner no longer has rejoins it.
fn joined_step(
    owner: Option<&DoorEntry>,
    owner_step: &Step,
    entries: &[&DoorEntry],
    spec: &ResolvedServiceSpec,
) -> (Step, Vec<Retiree>) {
    let owner_id = owner.map(Placed::id);
    let kept = canonical(entries, spec, |entry| {
        owner_id.is_some() && entry.facts.joined_to == owner_id
    });
    let stale = |entry: &DoorEntry| match (owner_step, owner.and_then(|owner| owner.facts.netns)) {
        (Step::Start(_), _) => true,
        (_, Some(owner_ns)) => entry.facts.netns.is_some_and(|ns| ns != owner_ns),
        (_, None) => false,
    };
    let step = match (reserved::step(kept, entries.iter().copied()), kept) {
        (Step::Keep(id), Some(entry)) if entry.facts.runtime.is_running() && stale(entry) => {
            Step::Rejoin(id)
        }
        (step, _) => step,
    };
    (
        step,
        retirees(entries.iter().copied(), kept.map(Placed::id)),
    )
}

/// The doors this Server last held, and the sealed token its connector carries.
#[derive(Debug, PartialEq)]
struct DoorsHeld {
    specs: DoorSpecs,
    sealed: Option<Ciphertext>,
}

/// The doors the inventory shows, rebuilt as this daemon pins them, or `None` when this
/// Server holds no holder with a Caddy joined to it, or its newest connector carries no
/// readable token, since planning without it would retire it. A connector left from a
/// Tunnel Door this Server closed is not held.
fn doors_held(inventory: &[DoorEntry], tunnel_closed: bool) -> Option<DoorsHeld> {
    let newest_of = |door: Door| newest_door(inventory, door);
    let holder = newest_of(Door::Holder)?;
    let proxy = newest(inventory.iter().filter(|entry| {
        entry.facts.door == Door::Proxy && usable(*entry) && entry.facts.joined_to.is_some()
    }))?;
    let sealed = match newest_of(Door::Tunnel).filter(|_| !tunnel_closed) {
        Some(connector) => Some(tunnel_sealed_token(
            &connector.observation.resolved_spec.container.labels,
        )?),
        None => None,
    };
    let ports = if holder.observation.resolved_spec.ports.is_empty() {
        IngressPorts::Closed
    } else {
        IngressPorts::Public
    };
    Some(DoorsHeld {
        specs: DoorSpecs::new(
            proxy.observation.resolved_spec.service_id,
            ports,
            sealed.as_ref(),
        ),
        sealed,
    })
}

fn newest_door(inventory: &[DoorEntry], door: Door) -> Option<&DoorEntry> {
    newest(
        inventory
            .iter()
            .filter(|entry| entry.facts.door == door && usable(*entry)),
    )
}

/// The Doors this Server holds open: the Public Door while its newest holder publishes
/// the host ports, and the Tunnel Door while a connector it didn't close remains.
fn doors_open(inventory: &[DoorEntry], tunnel_closed: bool) -> IngressDoors {
    let public = newest_door(inventory, Door::Holder)
        .is_some_and(|holder| !holder.observation.resolved_spec.ports.is_empty());
    let tunnel = !tunnel_closed && newest_door(inventory, Door::Tunnel).is_some();
    IngressDoors(
        [
            public.then_some(IngressDoor::Public),
            tunnel.then_some(IngressDoor::Tunnel),
        ]
        .into_iter()
        .flatten()
        .collect(),
    )
}

/// What a restart places: the doors this Server held, or `None`. A held connector comes
/// back only while the declaration names the Tunnel Door and this Server may take
/// traffic, so a withdrawn, cleared, missing or conflicting declaration leaves it at rest.
/// Held host ports the declaration doesn't open close, since Docker would otherwise
/// publish them again on its own.
fn restore_target(
    inventory: &[DoorEntry],
    tunnel_closed: bool,
    declared: &DoorsDeclared,
    routable: bool,
) -> Option<DoorsHeld> {
    let held = doors_held(inventory, tunnel_closed)?;
    if held.sealed.is_some() && !(declared.opens(IngressDoor::Tunnel) && routable) {
        tracing::warn!(
            ?declared,
            routable,
            "this Server held the Tunnel Door open but may not open it now; the connector stays at rest until the next `ployz ingress use`"
        );
        return None;
    }
    if !held.specs.holder.ports.is_empty() && !declared.opens(IngressDoor::Public) {
        tracing::warn!(
            ?declared,
            "this Server held the Public Door open but the Cluster doesn't declare it; its host ports close"
        );
        return Some(DoorsHeld {
            specs: DoorSpecs::new(
                held.specs.proxy.service_id,
                IngressPorts::Closed,
                held.sealed.as_ref(),
            ),
            sealed: held.sealed,
        });
    }
    Some(held)
}

fn stage_failure(stage: IngressStage, error: &Error) -> IngressDoorsFailure {
    let error = if let Error::Docker(docker) = error {
        RpcError::from(docker)
    } else if matches!(error, Error::NotParticipating | Error::DockerUnavailable) {
        RpcError::caused(RpcErrorCode::Unavailable, error)
    } else {
        RpcError::caused(RpcErrorCode::Internal, error)
    };
    IngressDoorsFailure { stage, error }
}

fn open_token(containers: &ContainerRuntime, sealed: &Ciphertext) -> Result<TunnelToken, Error> {
    containers
        .sealing()
        .open_platform(PlatformPurpose::IngressTunnel, sealed)
        .map_err(Error::TunnelToken)
}

async fn prepare_pins(containers: &ContainerRuntime, specs: &DoorSpecs) -> Result<(), Error> {
    for spec in [&specs.holder, &specs.proxy]
        .into_iter()
        .chain(specs.tunnel.iter().flat_map(TunnelSpecs::specs))
    {
        containers
            .doors()
            .prepare_pinned_image(&spec.container.image)
            .await?;
    }
    Ok(())
}

impl LocalMachine {
    /// Bring this Server's Ingress doors to the daemon's pinned wiring for the requested
    /// Doors. The Cluster's declaration is SetClusterDoors' to change, not this.
    ///
    /// # Errors
    ///
    /// Returns [`Error::UnsupportedDoors`] for a Door this release doesn't know,
    /// [`Error::TunnelTokenMissing`] and [`Error::TunnelToken`] for a Tunnel Door
    /// without a token this Cluster opens, a refusal to open a Door on a Server that is
    /// disputed or can't read the declaration, [`Error::DoorNotDeclared`] for a Door the
    /// declaration doesn't name and this Server doesn't hold open, and the admission
    /// errors of a creation. A Docker stage that fails is answered in the result's
    /// `failure` instead.
    pub async fn set_ingress_doors(
        &self,
        request: SetIngressDoorsRequest,
    ) -> Result<IngressDoorsSet, Error> {
        let doors = request.doors;
        let record = self.record();
        // What this Server holds open is read under the turn below, so only the refusals
        // that don't depend on it are checked before then.
        admit_change(
            &doors,
            &doors,
            &DoorsDeclared::of(&record),
            routable(&record),
        )?;
        let ports = if doors.has(IngressDoor::Public) {
            IngressPorts::Public
        } else {
            IngressPorts::Closed
        };
        let containers = self.docker()?.clone();
        let (sealed, token) = if doors.has(IngressDoor::Tunnel) {
            let sealed = request.sealed_token.ok_or(Error::TunnelTokenMissing)?;
            let token = open_token(&containers, &sealed)?;
            (Some(sealed), Some(token))
        } else {
            (None, None)
        };
        let specs = DoorSpecs::new(request.proxy_service, ports, sealed.as_ref());
        self.reserved_effect(Gate::Ingress)?;
        self.finish_installed(move |local| async move {
            let _doors = containers.doors().hold().await;
            local.require_management_access()?;
            local.reserved_effect(Gate::Ingress)?;
            let inventory = containers
                .doors()
                .door_inventory(&local.record().id())
                .await?;
            prepare_pins(&containers, &specs).await?;
            let turn = local.exclusive_turn().await?;
            let record = turn.record();
            let open = doors_open(&inventory, containers.machine_files().tunnel_door_closed());
            admit_change(
                &doors,
                &open,
                &DoorsDeclared::of(&record),
                routable(&record),
            )?;
            if let Some(token) = &token {
                containers
                    .machine_files()
                    .write_tunnel_token(token)
                    .map_err(Error::TunnelTokenFile)?;
            }
            turn.settle_doors(&turn, &containers, &inventory, &specs)
                .await
        })
        .await
    }

    /// Place again the doors this Server last held, after a reboot or a daemon restart.
    ///
    /// A reboot clears the opened token, and Docker starts the connector before the
    /// daemon writes it, so its start fails and Docker never retries. This opens the
    /// connector's sealed token, writes it, then starts whichever door is at rest. A door
    /// that runs stays as it is, and a Server with no doors places none.
    ///
    /// A held connector comes back only while the Cluster's declaration names the Tunnel
    /// Door and this Server may take traffic. Otherwise nothing is placed: the connector
    /// stays at rest with no token written until the next `ployz ingress use`, and Docker
    /// restarts the holder and Caddy by its own policy. Host ports the declaration doesn't
    /// open close.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TunnelToken`] when the connector's token no longer opens, and the
    /// errors of the Docker reads and the token write. A Docker stage that fails is
    /// answered in the result's `failure`.
    pub async fn restore_doors(&self) -> Result<Option<IngressDoorsSet>, Error> {
        let containers = self.docker()?.clone();
        self.reserved_effect(Gate::Ingress)?;
        self.finish_installed(move |local| async move {
            let _doors = containers.doors().hold().await;
            local.reserved_effect(Gate::Ingress)?;
            let inventory = containers
                .doors()
                .door_inventory(&local.record().id())
                .await?;
            let files = containers.machine_files();
            let record = local.record();
            let Some(held) = restore_target(
                &inventory,
                files.tunnel_door_closed(),
                &DoorsDeclared::of(&record),
                routable(&record),
            ) else {
                return Ok(None);
            };
            prepare_pins(&containers, &held.specs).await?;
            let token = held
                .sealed
                .as_ref()
                .map(|sealed| open_token(&containers, sealed))
                .transpose()?;
            let turn = local.exclusive_turn().await?;
            if let Some(token) = &token {
                files
                    .write_tunnel_token(token)
                    .map_err(Error::TunnelTokenFile)?;
            }
            turn.settle_doors(&turn, &containers, &inventory, &held.specs)
                .await
                .map(Some)
        })
        .await
    }

    /// Carry out the plan for `specs` in four stages: stop, holder, proxy, tunnel.
    ///
    /// The stop stage stops every door the plan replaces before anything starts. A
    /// failure in the stop or holder stage, or in a later stage that creates a door to
    /// replace doors the plan retires, undoes what the call did: it removes what it
    /// created, stops what it started, then starts again what it stopped. Any other
    /// failure leaves the completed stages in place for the next call to finish.
    ///
    /// Closing the Tunnel Door records that it is closed before the connector stops, so
    /// a restart part way through never brings it back. The record is cleared once no
    /// stopped connector remains, or when an undo started it again.
    async fn settle_doors(
        &self,
        _turn: &ExclusiveTurn,
        containers: &ContainerRuntime,
        inventory: &[DoorEntry],
        specs: &DoorSpecs,
    ) -> Result<IngressDoorsSet, Error> {
        let plan = plan_doors(inventory, specs);
        let files = containers.machine_files();
        let closing = plan.closes_tunnel();
        let reopening = specs.tunnel.is_some() && files.tunnel_door_closed();
        if closing {
            files
                .mark_tunnel_door_closed()
                .map_err(Error::TunnelDoorMarker)?;
        } else if reopening {
            files
                .clear_tunnel_door_closed()
                .map_err(Error::TunnelDoorMarker)?;
        }
        let mut set = IngressDoorsSet::default();
        let mut effects = Effects::default();
        if let Err((stage, error)) = self
            .place_doors(containers, specs, &plan, &mut set, &mut effects)
            .await
        {
            let undo = stage == IngressStage::Holder
                || (plan.creates_at(stage) && plan.retirees().next().is_some());
            let error = if undo {
                let unchanged = |outcome: DoorOutcome| {
                    (outcome.change == DoorChange::Unchanged).then_some(outcome)
                };
                set.holder = set.holder.and_then(unchanged);
                set.proxy = set.proxy.and_then(unchanged);
                self.undo(containers, &effects, error).await
            } else {
                error
            };
            let undone = undo && !matches!(error, Error::Cleanup(_));
            if closing || reopening {
                // A connector may run again only when the undo restarted the one this
                // close stopped, or this reopening got as far as its own.
                let connector_may_run = if closing {
                    undone
                } else {
                    stage == IngressStage::Tunnel && !undone
                };
                let recorded = if connector_may_run {
                    files.clear_tunnel_door_closed()
                } else {
                    files.mark_tunnel_door_closed()
                };
                if let Err(marker) = recorded {
                    tracing::warn!(
                        error = %ployz_core::error_chain::inline(&marker),
                        "could not record whether the Tunnel Door is closed"
                    );
                }
            }
            set.failure = Some(stage_failure(stage, &error));
            return Ok(set);
        }
        let mut connector_stays = false;
        for retiree in plan.retirees() {
            match containers
                .lifecycle()
                .remove(&retiree.id, crate::docker::VolumeDisposal::System, true)
                .await
            {
                Ok(()) => set.retired.push(retiree.id),
                Err(crate::docker::Error::ContainerNotFound(_)) => {}
                // Stopped and held, it serves nothing, and the next call retires it.
                Err(error) => {
                    connector_stays |= plan.retire_tunnels.contains(retiree);
                    tracing::warn!(
                        container = %retiree.id,
                        error = %ployz_core::error_chain::inline(&error),
                        "could not remove a replaced Ingress door"
                    );
                }
            }
        }
        if specs.tunnel.is_none() {
            if !connector_stays {
                files
                    .clear_tunnel_door_closed()
                    .map_err(Error::TunnelDoorMarker)?;
            }
            files
                .remove_tunnel_token()
                .map_err(Error::TunnelTokenFile)?;
        }
        Ok(set)
    }

    /// The stop, holder, proxy and tunnel stages, filling `set` as each completes. A
    /// failure names its stage, and the stop stage reports as the holder's.
    async fn place_doors(
        &self,
        containers: &ContainerRuntime,
        specs: &DoorSpecs,
        plan: &DoorPlan,
        set: &mut IngressDoorsSet,
        effects: &mut Effects,
    ) -> Result<(), (IngressStage, Error)> {
        let holder_stage = |error| (IngressStage::Holder, error);
        for retiree in plan.retirees() {
            self.stop_retiree(containers, retiree, Gate::Ingress, effects)
                .await
                .map_err(holder_stage)?;
        }
        set.holder = Some(
            self.place(
                containers,
                &specs.holder,
                &plan.holder,
                Gate::Ingress,
                effects,
            )
            .await
            .map_err(holder_stage)?,
        );
        set.proxy = Some(
            self.place(
                containers,
                &specs.proxy,
                &plan.proxy,
                Gate::Ingress,
                effects,
            )
            .await
            .map_err(|error| (IngressStage::Proxy, error))?,
        );
        if let (Some(pair), Some(step)) = (&specs.tunnel, &plan.tunnel) {
            let tunnel_stage = |error| (IngressStage::Tunnel, error);
            self.place(
                containers,
                &pair.origin,
                &step.origin,
                Gate::Ingress,
                effects,
            )
            .await
            .map_err(tunnel_stage)?;
            set.tunnel = Some(
                self.place(
                    containers,
                    &pair.connector,
                    &step.connector,
                    Gate::Ingress,
                    effects,
                )
                .await
                .map_err(tunnel_stage)?,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "ingress_doors_tests.rs"]
mod tests;
