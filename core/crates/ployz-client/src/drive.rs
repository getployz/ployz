//! The deploy driver for a client that signs nothing, such as Cloud's `drive-deploy`. It
//! deploys only what a person signed, each change under a Deploy lease on every Server it
//! touches, and keeps nothing once it returns.
//!
//! A signed plan is specs with the versions a person signed for them. A rule hand-off gives
//! every Server a signed automatic deploy rule names that rule, and deploys nothing. A push names a
//! commit of a branch: for each rule the Servers hold for that branch, a rule Server builds
//! the commit from the spec the rule carries. A tag follow deploys, for each Service a
//! registry rule covers and a Server runs, the digest its tag names now. Every Server checks
//! each signature and rule again, so the driver can withhold or reorder a change, never
//! widen one.
//!
//! ```text
//!   Rules ──▶ each Server a rule names holds it
//!   Signed ──────────────────────────────────┐
//!   Push ───▶ list rules ─▶ a Server builds ─┼─▶ plan ─▶ leases ─▶ confirm ─▶ release
//!   Follow ─▶ list rules ─▶ pin each tag ────┘
//! ```

pub mod branch_rules;
pub(crate) mod rules;

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use ployz_core::{
    DeployIntent, DeployOutcome, DockerVolumeName, ExecutionError, FailedOperation, GithubToken,
    MachineId, Namespace, PlanOptions, PruneScope, RequestedServiceSpec, RpcError, RuleId,
    RuleInstall, ServiceAttempt, ServiceName, ServiceRemovals,
    authority::{CommitSha, ServiceVersion, Signed},
    patch::{Base, ConflictKind, Patch, PatchError, overlay},
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::connect::Client;
use crate::deploy::lease::{Held, LeaseAsk, Leases};
use crate::deploy::{Approvals, Approved, DeployPlan, RuleProofs, cleanup::fresh_run, pipeline};
use crate::patch::{Unread, read_live_on};
pub use rules::{HeldRules, LeftOut, PushRule, RuleBranch, RuleHandedOut, RuleMissed};

/// How long a Server keeps this run's lease without a renewal.
const LEASE_TTL: Duration = Duration::from_secs(30);
/// How long a run waits for another run, a person's or a runner's, to finish on a Server.
const LEASE_PATIENCE: Duration = Duration::from_secs(10 * 60);
/// How many times a run plans again when the Servers it touches grow while it takes leases.
const PLAN_ATTEMPTS: usize = 3;

/// What one run of the driver is asked to deploy.
#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Drive {
    /// Specs a person signed, the versions they signed for them, and the Services the same
    /// Deploy removes, which need no signature.
    Signed {
        namespace: Namespace,
        specs: Vec<RequestedServiceSpec>,
        versions: Vec<Signed<ServiceVersion>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(optional, as = "Option<Vec<ServiceName>>")]
        removals: Vec<ServiceName>,
        /// Each Managed Volume whose first copy the Deploy makes, on the Server its signed
        /// birth names. Made only under a lease on every Server, once each listed its copies
        /// and none but that Server holds one.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        #[ts(optional, as = "Option<BTreeMap<DockerVolumeName, MachineId>>")]
        first_copies: BTreeMap<DockerVolumeName, MachineId>,
        /// The staged Patch the specs came from, as JSON. The Deploy is refused when landing
        /// it on what the Servers run by now gives other specs. `None` skips that check.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        patch: Option<String>,
        /// The Patches deployed from the same staging before this one was signed, the newest
        /// last, as JSON. What they set isn't someone else's change.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(optional, as = "Option<Vec<String>>")]
        after: Vec<String>,
    },
    /// Automatic deploy rules a person signed, each handed to every Server it names. It
    /// deploys nothing, so a run that ends here leaves no Service halfway.
    Rules { rules: Vec<RuleInstall> },
    Push {
        repository_id: u64,
        branch: String,
        commit: CommitSha,
        /// A token that may read the repository, for a Server to read the commit with.
        /// `None` reads a public repository.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reader: Option<GithubToken>,
        /// The Services staged in each Environment. One of a rule that isn't staged and never
        /// ran was discarded, so the push leaves it out. `None` leaves none out for that.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        staged: Option<BTreeMap<Namespace, BTreeSet<ServiceName>>>,
        /// The only Services it ships, in each Environment. `None` ships every one its rules
        /// cover.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        only: Option<BTreeMap<Namespace, BTreeSet<ServiceName>>>,
    },
    /// The digest each tag of a registry rule's running Services names now.
    Follow,
}

#[derive(Debug, Serialize, TS)]
pub struct DriveReport {
    /// Where each rule a hand-off brought is held, and every Server it missed.
    pub rules: Vec<RuleHandedOut>,
    pub deploys: Vec<DriveDeploy>,
}

#[derive(Debug, Serialize, TS)]
pub struct DriveDeploy {
    pub namespace: Namespace,
    /// The rule a push or a tag follow deployed under; `None` for a signed plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rule: Option<RuleId>,
    pub ended: Ended,
    /// The Services of the rule a push left as they were.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<ServiceName, LeftOut>>")]
    pub left_out: BTreeMap<ServiceName, LeftOut>,
}

#[derive(Debug, Serialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Ended {
    /// The Servers that answered already run what it would deploy.
    Unchanged {
        /// Servers that didn't answer and may still run an old copy of what it deploys.
        left_behind: BTreeSet<MachineId>,
    },
    Deployed {
        outcome: Box<DeployOutcome<ExecutionError>>,
        /// Servers where another run's steps may have run inside this one: its lease
        /// lapsed or passed on before the release.
        partial: BTreeSet<MachineId>,
        /// Servers the plan touched that didn't answer the lease request.
        unreached: BTreeSet<MachineId>,
        /// Servers that didn't answer and may still run an old copy of what it deployed.
        left_behind: BTreeSet<MachineId>,
        /// What stopped it, in words; `None` when every step completed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        stopped_by: Option<String>,
    },
    /// Nothing changed; `message` is user-facing copy.
    Refused { message: String },
}

/// What stopped a Deploy, naming the Service whose step it was when the step names one.
fn stopped_by(outcome: &DeployOutcome<ExecutionError>) -> Option<String> {
    let (service, error) = match outcome {
        DeployOutcome::Success { .. } => return None,
        DeployOutcome::Interrupted { .. } => {
            return Some("Another deploy took over before this one finished.".to_owned());
        }
        DeployOutcome::Failed { failed, .. } => match failed {
            FailedOperation::Operation { operation, error } => (operation.service_name(), error),
            FailedOperation::Replacement {
                operation, error, ..
            } => (Some(&operation.spec.name), error),
        },
    };
    Some(service.map_or_else(|| error.to_string(), |name| format!("{name}: {error}")))
}

impl Ended {
    /// Whether what it was asked to deploy runs.
    fn landed(&self) -> bool {
        match self {
            Self::Unchanged { .. } => true,
            Self::Deployed { stopped_by, .. } => stopped_by.is_none(),
            Self::Refused { .. } => false,
        }
    }

    fn refused(message: impl Into<String>) -> Self {
        Self::Refused {
            message: message.into(),
        }
    }
}

/// # Errors
/// Returns only when the Servers can't be listed, a signed plan asks nothing, or a hand-off
/// brings a rule that doesn't parse or too many, before anything changed; every later
/// failure is a run's outcome.
pub async fn drive(
    client: &mut Client,
    drive: Drive,
    cancellation: &CancellationToken,
) -> Result<DriveReport, RpcError> {
    let deploys = match drive {
        Drive::Rules { rules } => {
            return Ok(DriveReport {
                rules: rules::hand_out(client, rules).await?,
                deploys: Vec::new(),
            });
        }
        Drive::Signed {
            namespace,
            specs,
            versions,
            removals,
            first_copies,
            patch,
            after,
        } => {
            if specs.is_empty() && removals.is_empty() {
                return Err(RpcError::invalid_argument(
                    "This plan has nothing to deploy or remove.",
                ));
            }
            let staged = (patch.map(|patch| Staged::parse(&patch, &after)).transpose())
                .map_err(|error| RpcError::invalid_argument(error.to_string()))?;
            let approvals = Approvals::signed(versions, RuleProofs::default());
            let ended = deploy(
                client,
                &namespace,
                (specs, removals, first_copies),
                None,
                staged.as_ref(),
                approvals,
                cancellation,
            )
            .await;
            vec![DriveDeploy {
                namespace,
                rule: None,
                ended,
                left_out: BTreeMap::new(),
            }]
        }
        Drive::Push {
            repository_id,
            branch,
            commit,
            reader,
            staged,
            only,
        } => {
            let push = rules::Push {
                repository_id,
                branch,
                commit,
                reader,
                staged,
                only,
            };
            rules::push(client, &push, cancellation).await?
        }
        Drive::Follow => rules::follow(client, cancellation).await?,
    };
    Ok(DriveReport {
        rules: Vec::new(),
        deploys,
    })
}

/// The rules the Servers hold that deploy each push to a branch.
///
/// # Errors
/// Returns when no Server lists its rules.
pub async fn push_rules(client: &mut Client) -> Result<Vec<PushRule>, RpcError> {
    rules::push_rules(client).await
}

/// Deploy `specs` in `namespace` and remove `removals`, nothing else, carrying `approvals`,
/// under a Deploy lease on every Server the plan touches. Leases are taken in `MachineId`
/// order; when the Servers the plan touches grow while they are taken, it plans again. With
/// `ran`, a Service whose image a person picked meanwhile stays on it, as read under the
/// leases, where no rollback can land before the rollout. With `staged`, nothing changes
/// unless it still makes `specs` of what runs under those leases.
async fn deploy(
    client: &mut Client,
    namespace: &Namespace,
    (specs, removals, first_copies): (
        Vec<RequestedServiceSpec>,
        Vec<ServiceName>,
        BTreeMap<DockerVolumeName, MachineId>,
    ),
    mut ran: Option<&mut rules::Ran>,
    staged: Option<&Staged>,
    approvals: Approvals,
    cancellation: &CancellationToken,
) -> Ended {
    let mut changed: BTreeSet<ServiceName> = (specs.iter().map(|spec| spec.name.clone()))
        .chain(removals.iter().cloned())
        .collect();
    let options = PlanOptions {
        selected: (specs.iter().map(|spec| &spec.name))
            .chain(&removals)
            .map(|name| ServiceAttempt { name: name.clone() })
            .collect(),
        prune: PruneScope::Removals,
        removals: ServiceRemovals::from_names(removals),
        placement_seed: uuid::Uuid::new_v4().as_u64_pair().0,
        ..PlanOptions::default()
    };
    let mut intent = DeployIntent::new(namespace.clone(), specs, options)
        .with_first_copies(first_copies.clone());
    let run = fresh_run();
    let ask = LeaseAsk {
        environment: namespace.clone(),
        holder_run: run.clone(),
        ttl: LEASE_TTL,
        patience: LEASE_PATIENCE,
    };
    let mut leases: Option<Leases> = None;
    let mut leased = BTreeSet::new();
    for _ in 0..PLAN_ATTEMPTS {
        if leases.is_some()
            && let Some(ran) = ran.as_deref_mut()
        {
            ran.leave_picked(client, namespace, &mut changed).await;
            (intent.target).retain(|spec| changed.contains(&spec.name));
            (intent.options.selected).retain(|service| changed.contains(&service.name));
            if changed.is_empty() {
                release(client, leases).await;
                return Ended::Unchanged {
                    left_behind: BTreeSet::new(),
                };
            }
        }
        let Read {
            every,
            unread,
            base,
            planned,
        } = Box::pin(read_and_plan(client, namespace, &changed, &mut intent)).await;
        let (plan, census) = match planned {
            Ok(planned) => planned,
            Err(message) => {
                release(client, leases).await;
                return Ended::refused(message);
            }
        };
        if plan.preview().noop() {
            release(client, leases).await;
            return Ended::Unchanged {
                left_behind: left_behind(client, unread, namespace, &changed).await,
            };
        }
        if (plan.preview().volumes_to_create.iter())
            .any(|volume| volume.first_copy.is_some() && !first_copies.contains_key(&volume.name))
        {
            release(client, leases).await;
            return Ended::refused(
                "This deploy would make a new Managed Volume, which needs every Server that \
                 could hold it. Add the Volume to a Server first.",
            );
        }
        let mut touched = plan.servers();
        // A first copy starts only under a lease on every Server that could hold one.
        if !first_copies.is_empty() {
            touched.extend(every.iter().copied());
        }
        if !touched.is_subset(&leased) {
            release(client, leases.take()).await;
            leased.extend(touched);
            match Leases::acquire(client, &ask, &leased).await {
                Ok(taken) => leases = Some(taken),
                Err(error) => return Ended::refused(error.to_string()),
            }
            continue;
        }
        let mut leases = leases.unwrap_or_else(|| Leases::none(namespace.clone()));
        if !first_copies.is_empty()
            && let Err(refused) = no_copies(client, &leases, &every, &first_copies).await
        {
            leases.release(client).await;
            return refused;
        }
        if let Some(staged) = staged
            && let Err(refused) = still_lands(staged, base, &intent.target)
        {
            leases.release(client).await;
            return refused;
        }
        let held: BTreeMap<_, _> = (leased.iter())
            .filter_map(|machine| Some((*machine, leases.lease(machine)?)))
            .collect();
        let approved = Approved::new(client.clone(), approvals.clone().leased(held));
        let confirm = approved.confirm(&plan, Some(run), cancellation, None, None, census);
        tokio::pin!(confirm);
        let mut renewals = tokio::time::interval(LEASE_TTL / 3);
        renewals.tick().await;
        let outcome = loop {
            tokio::select! {
                outcome = &mut confirm => break outcome,
                _ = renewals.tick() => leases.renew(client).await,
            }
        };
        let unreached = leases.unreached().clone();
        let partial = (leases.release(client).await.into_iter())
            .filter(|(_, held)| *held == Held::Partial)
            .map(|(machine, _)| machine)
            .collect();
        let left_behind = left_behind(client, unread, namespace, &changed).await;
        return Ended::Deployed {
            stopped_by: stopped_by(&outcome),
            outcome: Box::new(outcome),
            partial,
            unreached,
            left_behind,
        };
    }
    release(client, leases).await;
    Ended::refused("The Servers this deploy touches kept changing while it took their leases.")
}

/// What the Servers run when a Deploy plans, and its plan over that.
struct Read {
    /// Every Server of the Cluster.
    every: BTreeSet<MachineId>,
    unread: Unread,
    /// `None` when the Servers didn't say what they run.
    base: Option<Base>,
    planned: Result<(DeployPlan, pipeline::CensusTail), String>,
}

/// Read what the Servers run and plan `intent` over it, bringing back what `unread` ones ran.
async fn read_and_plan(
    client: &mut Client,
    namespace: &Namespace,
    changed: &BTreeSet<ServiceName>,
    intent: &mut DeployIntent,
) -> Read {
    let machines = match client.machines().await {
        Ok(machines) => machines,
        Err(error) => {
            return Read {
                every: BTreeSet::new(),
                unread: Unread::default(),
                base: None,
                planned: Err(ployz_core::error_chain::row(&error)),
            };
        }
    };
    let every: BTreeSet<_> = machines.iter().map(|machine| machine.machine.id).collect();
    let asking = client.clone();
    let budget = crate::connect::target_read_timeout();
    let (live, planned) = tokio::join!(
        read_live_on(&asking, machines.clone(), budget),
        pipeline::plan_namespace(client, intent, machines.clone()),
    );
    let (base, unread) = match live {
        Ok(live) => (Some(live.base(namespace)), live.unread()),
        Err(_) => (
            None,
            Unread {
                omitted: every.iter().copied().collect(),
                ..Unread::default()
            },
        ),
    };
    let returning = unread.returning(client, namespace, changed).await;
    let planned = if returning == intent.options.returning {
        planned
    } else {
        intent.options.returning = returning;
        pipeline::plan_namespace(client, intent, machines).await
    };
    Read {
        every,
        unread,
        base,
        planned: planned.map_err(|error| error.to_string()),
    }
}

/// The staged Patch a person signed specs for, and those they deployed from it before.
struct Staged {
    patch: Patch,
    after: Vec<Patch>,
}

impl Staged {
    fn parse(patch: &str, after: &[String]) -> Result<Self, PatchError> {
        Ok(Self {
            patch: Patch::from_json(patch)?,
            after: (after.iter().map(|patch| Patch::from_json(patch))).collect::<Result<_, _>>()?,
        })
    }
}

/// Refuse `specs` unless `staged`, which a person signed them for, still makes them of what
/// runs. A signed spec is whole and names no version it changes, so nothing else tells that
/// rolling it out would take back a setting deployed since.
fn still_lands(
    staged: &Staged,
    base: Option<Base>,
    specs: &[RequestedServiceSpec],
) -> Result<(), Ended> {
    let Some(base) = base else {
        return Err(Ended::refused(
            "Your servers didn't say what they run, so nothing was deployed. Deploy again.",
        ));
    };
    let now = overlay(&staged.patch, &base.handed(staged.after.iter().cloned()));
    let Some(changed) = specs.iter().find(|spec| !now.deploys(spec)) else {
        return Ok(());
    };
    let name = &changed.name;
    let conflict = (now.conflicts.iter()).find(|conflict| conflict.service == *name);
    Err(Ended::refused(
        match conflict.map(|conflict| &conflict.kind) {
            Some(ConflictKind::Unread) => format!(
                "The server that runs {name} didn't answer, so nothing was deployed. Deploy again once it's back."
            ),
            Some(ConflictKind::Moved { field }) => format!(
                "Another deploy changed {name}'s {field} after you signed this one, so this one changed nothing. Discard changes to {name}, then set them again."
            ),
            _ => format!(
                "Another deploy changed {name} after you signed this one, so this one changed nothing. Deploy again to keep both changes."
            ),
        },
    ))
}

/// The Servers of `unread` that may still run a copy of a Service in `changed`, as
/// `ployz deploy` judges them.
async fn left_behind(
    client: &Client,
    unread: Unread,
    namespace: &Namespace,
    changed: &BTreeSet<ServiceName>,
) -> BTreeSet<MachineId> {
    let left = (unread.running(client, namespace, |_, name| changed.contains(name))).await;
    (left.failures.into_iter().map(|failure| failure.machine_id))
        .chain(left.omitted)
        .collect()
}

/// Refuse a first copy unless every Server in `every` is leased and listed its copies under
/// the lease, and none but each copy's own Server holds one: the same rule as a client's
/// `volume add`.
async fn no_copies(
    client: &Client,
    leases: &Leases,
    every: &BTreeSet<MachineId>,
    first_copies: &BTreeMap<DockerVolumeName, MachineId>,
) -> Result<(), Ended> {
    let read = crate::cluster::fan_out(every, |machine| {
        let (mut client, deploy_lease) = (client.clone(), leases.lease(machine));
        async move {
            let Some(deploy_lease) = deploy_lease else {
                return Ok(None);
            };
            let request = ployz_core::ListVolumesRequest {
                observed: None,
                deploy_lease: Some(deploy_lease),
            };
            let target = ployz_core::MachineTarget::from(machine);
            let call = crate::cluster::Call::target_read(&target);
            (client
                .call::<ployz_core::op::ListVolumes>(request, call)
                .await)
                .map(Some)
        }
    })
    .await;
    let mut listed = BTreeSet::new();
    for answer in read.successes {
        let (machine, inventory) = (answer.machine_id, answer.value);
        listed.insert(machine);
        let held = (inventory.volumes.iter().map(|volume| &volume.id.name))
            .chain(inventory.failures.iter().map(|failure| &failure.id.name));
        for name in held {
            if first_copies.get(name).is_some_and(|home| *home != machine) {
                return Err(Ended::refused(format!(
                    "Volume {name} already has a copy on another Server."
                )));
            }
        }
    }
    leases.first_copy(every, &listed).map_err(|_| {
        Ended::refused("Not every Server answered, so no Volume's first copy can be made.")
    })
}

async fn release(client: &Client, leases: Option<Leases>) {
    if let Some(leases) = leases {
        leases.release(client).await;
    }
}
