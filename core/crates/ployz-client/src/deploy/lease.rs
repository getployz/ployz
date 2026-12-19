//! A driver's Deploy leases: one per Machine it touches, for one Environment.
//!
//! The driver acquires in `MachineId` order, so two drivers never each hold a lease the
//! other waits for, skips a Machine it can't reach, and carries each Machine's lease on
//! every step it sends there. It reports a Machine done only when the release says the
//! lease was held throughout. A Managed Volume's first copy needs a lease on every
//! candidate Server. The protocol is model-checked in `ployz-verify/src/deploy_lease.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use ployz_core::{
    AcquireDeployLeaseRequest, DeployLease, DeployLeaseAcquired, DeployLeaseId,
    DeployLeaseReleased, DeployLeaseRenewed, DeployLeaseResendKey, DeploymentLogId, MachineId,
    MachineTarget, Namespace, ReleaseDeployLeaseRequest, RenewDeployLeaseRequest, RpcError, op,
};
use tokio::time::Instant;

use crate::cluster::Call;
use crate::connect::Client;

/// How long a driver waits between asks while another run holds a Machine's lease.
const HELD_POLL: Duration = Duration::from_secs(1);

/// The lease calls a driver makes, one Machine at a time.
#[expect(async_fn_in_trait, reason = "internal workspace trait")]
pub trait LeaseCalls {
    async fn acquire(
        &self,
        machine: MachineId,
        request: AcquireDeployLeaseRequest,
    ) -> Result<DeployLeaseAcquired, RpcError>;
    async fn renew(
        &self,
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseRenewed, RpcError>;
    async fn release(
        &self,
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseReleased, RpcError>;
}

impl LeaseCalls for Client {
    async fn acquire(
        &self,
        machine: MachineId,
        request: AcquireDeployLeaseRequest,
    ) -> Result<DeployLeaseAcquired, RpcError> {
        self.clone()
            .call::<op::AcquireDeployLease>(
                request,
                Call::keyed().to(&MachineTarget::from(&machine)),
            )
            .await
            .map_err(crate::connect::rpc_error)
    }

    async fn renew(
        &self,
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseRenewed, RpcError> {
        self.clone()
            .call::<op::RenewDeployLease>(
                RenewDeployLeaseRequest { lease_id },
                Call::converging().to(&MachineTarget::from(&machine)),
            )
            .await
            .map_err(crate::connect::rpc_error)
    }

    async fn release(
        &self,
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseReleased, RpcError> {
        self.call_shared::<op::ReleaseDeployLease>(
            ReleaseDeployLeaseRequest { lease_id },
            Call::once().to(&MachineTarget::from(&machine)),
        )
        .await
        .map_err(crate::connect::rpc_error)
    }
}

/// What a run asks for: the Environment, the run that holds the leases, and the TTL each
/// Machine counts on its own clock.
#[derive(Clone, Debug)]
pub struct LeaseAsk {
    pub environment: Namespace,
    pub holder_run: DeploymentLogId,
    pub ttl: Duration,
    /// How long the run waits for another run's lease before it gives up.
    pub patience: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum LeaseError {
    #[error("Another Deploy still holds this Environment on a Server after waiting.")]
    Held {
        machine: MachineId,
        /// The holding run's name, or `None` for a step outside any lease.
        holder_run: Option<DeploymentLogId>,
    },
    #[error("A Server refused this run's Deploy lease.")]
    Refused {
        machine: MachineId,
        #[source]
        source: RpcError,
    },
}

/// The leases one run holds, by Machine, and the Machines it could not reach.
#[derive(Debug)]
pub struct Leases {
    environment: Namespace,
    held: BTreeMap<MachineId, DeployLeaseId>,
    unreached: BTreeSet<MachineId>,
    /// Machines whose lease a renewal found gone: every later step there is refused.
    lost: BTreeSet<MachineId>,
}

/// How a run ended on one Machine, as its release says.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Held {
    /// The lease stayed this Machine's live grant from its grant to the release.
    Throughout,
    /// The lease lapsed or passed to another run on the way: report the Machine partial.
    Partial,
}

#[derive(Debug, thiserror::Error)]
#[error(
    "A Managed Volume's first copy needs every candidate Server, and this run could not lease them all."
)]
pub struct FirstCopyRefused {
    pub unleased: BTreeSet<MachineId>,
}

impl Leases {
    /// No lease, for a run that touches no Machine.
    #[must_use]
    pub fn none(environment: Namespace) -> Self {
        Self {
            environment,
            held: BTreeMap::new(),
            unreached: BTreeSet::new(),
            lost: BTreeSet::new(),
        }
    }

    /// Take the lease on each of `machines`, in `MachineId` order, waiting while another run
    /// holds one and skipping one that doesn't answer.
    ///
    /// # Errors
    ///
    /// [`LeaseError::Held`] when another run still holds a Machine after `ask.patience`,
    /// and [`LeaseError::Refused`] for any other refusal. Either way the leases already
    /// taken are released first.
    pub async fn acquire(
        calls: &impl LeaseCalls,
        ask: &LeaseAsk,
        machines: &BTreeSet<MachineId>,
    ) -> Result<Self, LeaseError> {
        let mut leases = Self {
            environment: ask.environment.clone(),
            held: BTreeMap::new(),
            unreached: BTreeSet::new(),
            lost: BTreeSet::new(),
        };
        let give_up = Instant::now() + ask.patience;
        for &machine in machines {
            // One key per Machine, so one Machine that saw it learns no other Machine's grant.
            let resend_key = DeployLeaseResendKey::random();
            let request = AcquireDeployLeaseRequest {
                environment: ask.environment.clone(),
                holder_run: ask.holder_run.clone(),
                resend_key,
                ttl_seconds: ask.ttl.as_secs().max(1),
            };
            let failed = loop {
                match calls.acquire(machine, request.clone()).await {
                    Ok(DeployLeaseAcquired::Granted { lease_id, .. }) => {
                        leases.held.insert(machine, lease_id);
                        break None;
                    }
                    Ok(DeployLeaseAcquired::Held { holder_run, .. }) => {
                        if Instant::now() >= give_up {
                            break Some(LeaseError::Held {
                                machine,
                                holder_run,
                            });
                        }
                        tokio::time::sleep(HELD_POLL).await;
                        // The leases taken so far must outlast the wait.
                        leases.renew(calls).await;
                    }
                    Err(error) if super::listing_gap(&error) => {
                        leases.unreached.insert(machine);
                        break None;
                    }
                    Err(source) => break Some(LeaseError::Refused { machine, source }),
                }
            };
            if let Some(failed) = failed {
                leases.release(calls).await;
                return Err(failed);
            }
        }
        Ok(leases)
    }

    /// The lease each step sent to `machine` carries, or `None` for a Machine this run
    /// does not hold, where it sends nothing.
    #[must_use]
    pub fn lease(&self, machine: &MachineId) -> Option<DeployLease> {
        if self.lost.contains(machine) {
            return None;
        }
        self.held.get(machine).map(|&lease_id| DeployLease {
            environment: self.environment.clone(),
            lease_id,
        })
    }

    #[must_use]
    pub fn unreached(&self) -> &BTreeSet<MachineId> {
        &self.unreached
    }

    /// Allow a Managed Volume's first copy only when this run holds a lease on every
    /// Server in `candidates`, and each one's copy listing, sent under that lease, answered
    /// (`listed`). A refused or unanswered listing is no evidence that no copy exists.
    ///
    /// # Errors
    ///
    /// [`FirstCopyRefused`] naming each candidate this run holds no live lease on or did
    /// not list.
    pub fn first_copy(
        &self,
        candidates: &BTreeSet<MachineId>,
        listed: &BTreeSet<MachineId>,
    ) -> Result<(), FirstCopyRefused> {
        let unleased: BTreeSet<_> = candidates
            .iter()
            .filter(|machine| self.lease(machine).is_none() || !listed.contains(machine))
            .copied()
            .collect();
        if unleased.is_empty() {
            Ok(())
        } else {
            Err(FirstCopyRefused { unleased })
        }
    }

    /// Renew every lease still held. A lease a Machine no longer grants is lost: the run
    /// sends nothing more there and reports it partial. A Machine that doesn't answer keeps
    /// its lease until its TTL.
    pub async fn renew(&mut self, calls: &impl LeaseCalls) {
        for (&machine, &lease_id) in &self.held {
            if self.lost.contains(&machine) {
                continue;
            }
            if let Ok(DeployLeaseRenewed::Lost) = calls.renew(machine, lease_id).await {
                self.lost.insert(machine);
            }
        }
    }

    /// Release every lease and say, per Machine, whether it was held throughout. A
    /// Machine whose release goes unanswered is partial: its lease ends by its TTL.
    pub async fn release(self, calls: &impl LeaseCalls) -> BTreeMap<MachineId, Held> {
        let mut ended = BTreeMap::new();
        for (machine, lease_id) in self.held {
            let held = match calls.release(machine, lease_id).await {
                Ok(DeployLeaseReleased::Released {
                    held_throughout: true,
                }) if !self.lost.contains(&machine) => Held::Throughout,
                Ok(DeployLeaseReleased::Released { .. } | DeployLeaseReleased::Lost) | Err(_) => {
                    Held::Partial
                }
            };
            ended.insert(machine, held);
        }
        ended
    }
}

#[cfg(test)]
#[path = "lease_tests.rs"]
mod tests;
