//! The gen every new copy of a Deploy run takes, minted once when the run starts
//! executing, and what the entry Machine's store says of the Machines the plan did not
//! observe.

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use ployz_core::{
    ContainerKind, ContainerObservation, ExecutionError, Gen, MachineAction, MachineId,
    QualifiedService, RpcError, RpcErrorCode,
};
use ployz_decide::copy_gen::{self, Unmintable};
use tokio_util::sync::CancellationToken;

use super::machine_error;
use crate::deploy::cleanup;
use crate::deploy::machine_calls::MachineOperations;
use crate::deploy::machine_calls::naming_machine;
use crate::deploy::planning::Facts;

/// How long a removal waits on the entry Machine's store for the copies on Machines
/// the plan did not observe.
pub(super) const STORED_WAIT: Duration = Duration::from_secs(5);

/// When a run starts executing, and its random draw: together they mint its gen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Start {
    pub(crate) at: SystemTime,
    pub(crate) draw: u16,
}

impl Start {
    pub(crate) fn now() -> Self {
        let [low, high, ..] = *uuid::Uuid::new_v4().as_bytes();
        Self {
            at: SystemTime::now(),
            draw: u16::from_le_bytes([low, high]),
        }
    }
}

pub(super) struct Gens<'a> {
    /// The run's gen, or why it has none.
    r#gen: Result<Gen, RpcError>,
    stored: tokio::sync::OnceCell<Result<Vec<ContainerObservation>, RpcError>>,
    /// Machines whose Containers the plan's snapshot did not list.
    unobserved: &'a BTreeSet<MachineId>,
    /// The Services this Deploy takes out wherever they run.
    retiring: &'a BTreeSet<QualifiedService>,
}

/// A removal's copies of its Service on the Machines this Deploy did not observe.
pub(super) enum Unreached {
    /// None keeps the route: every Machine was observed, the store lists no In or
    /// Pending copy there, or the Service stays and its other copies are its own.
    None,
    /// The entry Machine's store lists these there, each In or Pending.
    Copies(Vec<cleanup::Copy>),
    /// The store could not be read, so a copy there may keep the route.
    Unknown,
}

impl Unreached {
    /// Whether a proxy may keep routing the Service once its live copy is Out, so
    /// that the drain could never confirm.
    pub(super) fn may_keep_route(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub(super) fn copies(&self) -> &[cleanup::Copy] {
        match self {
            Self::Copies(copies) => copies,
            Self::None | Self::Unknown => &[],
        }
    }
}

impl<'a> Gens<'a> {
    /// The run's gen, above the newest copy the plan saw and ordered by `start`
    /// against other runs. A copy's gen orders it only among its Service's copies, so
    /// every Service of the run shares it, and the run's copies never outrank each other.
    pub(super) fn new(facts: &'a Facts, start: Start) -> Self {
        let newest = facts.newest_copy.as_ref();
        let r#gen = copy_gen::mint(start.at, start.draw, newest.map(|copy| copy.copy_gen()))
            .map_err(|unmintable| match (unmintable, newest) {
                (Unmintable::Newest, Some(newest)) => naming_machine(
                    RpcError::new(
                        RpcErrorCode::Conflict,
                        format!(
                            "copy {} of {} is at gen {}, so no newer copy can be numbered above it",
                            newest.container_id,
                            newest.identity(),
                            newest.copy_gen()
                        ),
                    ),
                    &newest.machine_id,
                ),
                (Unmintable::Newest | Unmintable::Clock, _) => RpcError::new(
                    RpcErrorCode::Conflict,
                    format!(
                        "this computer's clock reads {:?}, too far ahead to number a new copy",
                        start.at
                    ),
                ),
            });
        Self {
            r#gen,
            stored: tokio::sync::OnceCell::new(),
            unobserved: &facts.unobserved_containers,
            retiring: &facts.retiring,
        }
    }

    /// The gen every new copy of this run takes.
    #[expect(
        clippy::result_large_err,
        reason = "ExecutionError is the Deploy's wire failure value; every step returns it unboxed"
    )]
    pub(super) fn r#gen(&self) -> Result<Gen, ExecutionError> {
        self.r#gen
            .clone()
            .map_err(|error| machine_error(MachineAction::CreateContainer, error))
    }

    /// What a removal knows of `service`'s copies on the Machines this Deploy did
    /// not observe. Every proxy reads the entry Machine's store too, so while a row
    /// there is In or Pending, a copy sent Out beside it stays routed and its drain
    /// never confirms. Only a Service this Deploy removes must reach them. One it
    /// keeps owns its other copies, so they are [`Unreached::None`] to its cleanup.
    pub(super) async fn unreached<C: MachineOperations>(
        &self,
        client: &C,
        service: &QualifiedService,
        cancellation: &CancellationToken,
    ) -> Result<Unreached, ExecutionError> {
        if self.unobserved.is_empty() || !self.retiring.contains(service) {
            return Ok(Unreached::None);
        }
        let Ok(stored) = self.stored(client, cancellation).await? else {
            return Ok(Unreached::Unknown);
        };
        let copies: Vec<_> = stored
            .iter()
            .filter(|copy| {
                copy.identity() == *service
                    && self.unobserved.contains(&copy.machine_id)
                    && copy.rotation().keeps_route()
            })
            .map(cleanup::Copy::observed)
            .collect();
        Ok(if copies.is_empty() {
            Unreached::None
        } else {
            Unreached::Copies(copies)
        })
    }

    /// The Service Containers in the entry Machine's store, read once per Deploy,
    /// or why the read failed or outlasted [`STORED_WAIT`]. The store keeps the
    /// rows of a Machine that did not answer. Without the read, removals follow the
    /// live answers.
    async fn stored<C: MachineOperations>(
        &self,
        client: &C,
        cancellation: &CancellationToken,
    ) -> Result<&Result<Vec<ContainerObservation>, RpcError>, ExecutionError> {
        self.stored
            .get_or_try_init(|| async {
                let read = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Err(ExecutionError::Cancelled),
                    read = tokio::time::timeout(STORED_WAIT, client.replicated_containers()) => read,
                };
                let containers = match read {
                    Ok(Ok(containers)) => containers,
                    Ok(Err(error)) => {
                        tracing::warn!(
                            code = error.code.as_str(),
                            error = error.message.as_str(),
                            "couldn't read the entry Machine's store; removals follow the live answers only"
                        );
                        return Ok(Err(error));
                    }
                    Err(_) => {
                        tracing::warn!(
                            wait = ?STORED_WAIT,
                            "the entry Machine's store didn't answer in time; removals follow the live answers only"
                        );
                        return Ok(Err(RpcError::unavailable(format!("the store didn't answer in {STORED_WAIT:?}"))));
                    }
                };
                Ok(Ok(containers
                    .into_iter()
                    .filter(|copy| copy.kind == ContainerKind::ServiceContainer)
                    .collect()))
            })
            .await
    }
}
