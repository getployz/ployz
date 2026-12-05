//! Going on with a removal: what comes off the Servers next, admitting it under
//! the mark, and deleting what no longer runs.

use std::collections::BTreeSet;

use ployz_core::{Namespace, RpcError, RpcErrorCode, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use super::mark::{self, Accepted, Closed, Evidence, Mark, State};
use super::{
    Left, LeftStatus, Removal, Residual, Target, Waiting, guard, guard_removal, teardown_order,
};
use crate::automation::{Automated, Skipped};
use crate::deployment::admit::{AdmitRemoval, ShutDown};
use crate::deployment::loss::{RemovedVolume, VolumeLoss, held, removed};
use crate::deployment::{self, DeploymentStatus, DeploymentSummary, Outcome};
use crate::error;
use crate::followup::FollowUp;
use crate::id::{DeploymentId, EnvironmentId, ProjectId, RemovalId};
use crate::review::approval;
use crate::scope::{self, Environment, EnvironmentSummary};
use crate::storage::Tx;
use crate::{Actor, Trusted};

/// List what comes off the Servers next, across every removal under way.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct DueQuery {}

/// An Environment whose removal Deployment may be admitted now.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Due {
    pub environment: EnvironmentSummary,
    /// The Servers its last removal failed on, when it failed.
    pub failed_on: Vec<String>,
}

/// Where one member of a removal stands, before anyone admits it.
enum Standing {
    /// Nothing of it runs on the Servers.
    Gone,
    InFlight(Box<DeploymentSummary>),
    /// Its last removal may or may not have run.
    Unknown,
    /// Another Environment comes off first, or it can't come off on its own.
    Blocked(RpcError),
    Due,
}

fn standing(tx: &mut dyn Tx, mark: &Mark, environment: &Environment) -> Result<Standing, RpcError> {
    let id = &environment.summary.id;
    if deployment::on_servers(tx, id)?.is_none() {
        return Ok(Standing::Gone);
    }
    if let Some(running) = deployment::in_flight(tx, id)? {
        return Ok(Standing::InFlight(Box::new(running)));
    }
    if deployment::latest_removal(tx, id)?
        .is_some_and(|latest| latest.status == DeploymentStatus::Unknown)
    {
        return Ok(Standing::Unknown);
    }
    let structural = match mark.target {
        Target::Environment(_) => guard(tx, environment),
        Target::Project(_) => Ok(()),
    };
    match structural.and_then(|()| guard_removal(tx, environment)) {
        Ok(()) => Ok(Standing::Due),
        Err(error) => Ok(Standing::Blocked(error)),
    }
}

fn unknown(environment: &Environment) -> String {
    format!(
        "Nobody knows whether removing {} ran: remove it by hand",
        environment.summary.name
    )
}

/// The members of `mark` that still exist, in the order they come off.
pub(super) fn alive(tx: &mut dyn Tx, mark: &Mark) -> Result<Vec<EnvironmentId>, RpcError> {
    match &mark.target {
        Target::Environment(id) => Ok(vec![id.clone()]),
        Target::Project(project) => {
            let members = scope::members(tx, project)?;
            let default = default_of(tx, project)?;
            Ok(teardown_order(&members, &default)
                .into_iter()
                .filter(|member| mark.members.contains(&member.id))
                .map(|member| member.id.clone())
                .collect())
        }
    }
}

fn default_of(tx: &mut dyn Tx, project: &ProjectId) -> Result<EnvironmentId, RpcError> {
    tx.query(
        "SELECT default_environment_id FROM config_project WHERE id = ?1",
        &[project.as_str().into()],
    )?
    .first()
    .ok_or_else(|| error::corrupt("Removal Project"))?
    .parse::<EnvironmentId>(0, "Project")
}

pub(crate) fn due(tx: &mut dyn Tx, who: &Actor) -> Result<Vec<Due>, RpcError> {
    let mut due = Vec::new();
    for mark in mark::unfinished(tx, who)? {
        for member in alive(tx, &mark)? {
            let environment = scope::load_by_id(tx, &member)?;
            if !matches!(standing(tx, &mark, &environment)?, Standing::Due) {
                continue;
            }
            let failed_on = match deployment::latest_removal(tx, &member)? {
                Some(failed) if failed.status == DeploymentStatus::Failed => {
                    deployment::failed_on(tx, &failed.id)?
                }
                _ => Vec::new(),
            };
            due.push(Due {
                environment: environment.summary,
                failed_on,
            });
        }
    }
    Ok(due)
}

/// Admit what comes off next under `mark` and delete what no longer runs:
/// `remove()` going on right after it wrote the mark.
pub(super) fn go_on(
    tx: &mut dyn Tx,
    who: &Actor,
    mark: &mut Mark,
    trusted: &Trusted,
    waiting_on: Vec<Waiting>,
) -> Result<Removal, RpcError> {
    let mut left = Vec::new();
    for member in alive(tx, mark)? {
        let environment = scope::lock_id(tx, who, &member)?;
        let (deployment, status, why) = match standing(tx, mark, &environment)? {
            Standing::Gone => continue,
            Standing::InFlight(running) if running.remove => {
                (Some(*running), LeftStatus::Removing, None)
            }
            // A Deployment someone authored goes first; the removal waits for it.
            Standing::InFlight(running) => (
                None,
                LeftStatus::WaitingTurn,
                Some(format!("Deployment {} goes first", running.label())),
            ),
            Standing::Unknown => (None, LeftStatus::Stalled, Some(unknown(&environment))),
            Standing::Blocked(error) => (None, LeftStatus::WaitingTurn, Some(error.message)),
            Standing::Due => {
                let id = DeploymentId::fresh();
                let admitting = (&environment, &id);
                match admit_member(tx, who, admitting, mark, trusted, true) {
                    Ok(admitted) if !admitted.in_flight => continue,
                    Ok(admitted) => (Some(admitted), LeftStatus::Removing, None),
                    Err(error) if error.code == RpcErrorCode::Conflict => {
                        (None, LeftStatus::Stalled, Some(error.message))
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        left.push(Left {
            services: services(&environment)?,
            environment: environment.summary,
            deployment,
            status,
            why,
        });
    }
    if finish(tx, mark)?.is_some() {
        return Ok(Removal::Removed {
            residuals: mark.residuals.clone(),
        });
    }
    if mark.state == State::Trashed
        && let Some(deletes_at) = mark.deletes_at
    {
        return Ok(Removal::Trashed {
            id: mark.id.clone(),
            deletes_at,
            residuals: mark.residuals.clone(),
        });
    }
    Ok(Removal::Removing {
        id: mark.id.clone(),
        left,
        waiting_on,
    })
}

fn services(environment: &Environment) -> Result<Vec<ServiceName>, RpcError> {
    environment
        .working
        .services
        .iter()
        .map(crate::scope::service_name)
        .collect()
}

fn finish(tx: &mut dyn Tx, mark: &mut Mark) -> Result<Option<Vec<EnvironmentSummary>>, RpcError> {
    let mut gone = Vec::new();
    for member in alive(tx, mark)? {
        if deployment::on_servers(tx, &member)?.is_some() {
            return Ok(None);
        }
        gone.push(scope::load_by_id(tx, &member)?);
    }
    let mut residuals = Vec::new();
    for environment in &gone {
        let forgotten = deployment::latest_removal(tx, &environment.summary.id)?
            .is_some_and(|latest| latest.outcome == Some(Outcome::Forgotten));
        if forgotten {
            residuals.push(Residual {
                environment: environment.summary.name.clone(),
                services: services(environment)?,
            });
        }
    }
    let now = crate::storage::now();
    if mark.deletes_at.is_some_and(|deletes_at| deletes_at > now) {
        if mark.state == State::Removing
            && let mark::Finished::Moved = mark::trash(tx, &mark.id, &residuals)?
        {
            mark.state = State::Trashed;
            mark.residuals = residuals;
        }
        return Ok(None);
    }
    // Before the delete, which it decides: a cancel that committed since this
    // transaction read the mark left a tombstone, and the target stays.
    if let mark::Finished::Stayed = mark::finish(tx, &mark.id, &residuals, now)? {
        return Ok(None);
    }
    mark.residuals = residuals;
    match &mark.target {
        Target::Environment(id) => scope::purge(tx, id)?,
        Target::Project(id) => {
            // The delete cascades onto its plans and Environments: take them first, in order.
            scope::lock_project(tx, id)?;
            crate::pull_request::preview::lock_project_plans(tx, id)?;
            let members = scope::members(tx, id)?;
            scope::lock_all(tx, members.into_iter().map(|member| member.id))?;
            mark::finish_members(tx, id)?;
            crate::storage::ranked::take(crate::storage::ranked::Lock::project(id));
            tx.execute(
                "DELETE FROM config_project WHERE id = ?1",
                &[id.as_str().into()],
            )?;
        }
    }
    Ok(Some(gone.into_iter().map(|gone| gone.summary).collect()))
}

/// Move a removal on without admitting anything: tell Cloud what to admit, and
/// delete its target once nothing of it runs.
fn settle(
    tx: &mut dyn Tx,
    who: &Actor,
    mark: &mut Mark,
    automated: &mut Automated,
) -> Result<(), RpcError> {
    for member in alive(tx, mark)? {
        let environment = scope::lock_id(tx, who, &member)?;
        let skip = |automated: &mut Automated, reason: String| {
            automated.skipped.push(Skipped {
                environment: member.clone(),
                reason,
            });
        };
        match standing(tx, mark, &environment)? {
            Standing::Gone | Standing::InFlight(_) => {}
            Standing::Unknown => skip(automated, unknown(&environment)),
            Standing::Blocked(error) => {
                if matches!(mark.target, Target::Environment(_)) {
                    skip(automated, error.message);
                }
            }
            Standing::Due => automated.closing.push(environment.summary),
        }
    }
    if let Some(removed) = finish(tx, mark)? {
        automated.removed.extend(removed);
    }
    Ok(())
}

/// Close a Branch as the Store: remove it with everything it holds, unless
/// someone cancelled its removal. What it is deploying stops first.
pub(crate) fn close(
    tx: &mut dyn Tx,
    who: &Actor,
    id: &EnvironmentId,
    because: Closed,
    automated: &mut Automated,
) -> Result<(), RpcError> {
    let environment = scope::lock_id(tx, who, id)?;
    let target = Target::Environment(id.clone());
    let mut mark = match mark::of(tx, &target)? {
        Some(mark) if mark.state != State::Removing => return Ok(()),
        Some(mark) => mark,
        None => {
            if mark::naming(tx, id)?.is_some() {
                return Ok(());
            }
            let summary = &environment.summary;
            let mark = Mark::new(
                who,
                (target, summary.to_string()),
                vec![id.clone()],
                [(id.clone(), Accepted::Everything { because })].into(),
            );
            mark::save(tx, who, &mark)?;
            mark
        }
    };
    if let Some(running) = deployment::in_flight(tx, id)?.filter(|running| {
        !running.remove
            && matches!(
                running.status,
                DeploymentStatus::Queued | DeploymentStatus::Running
            )
    }) {
        deployment::cancel(tx, who, &running.id)?;
    }
    // A push held for CI here would otherwise wait forever.
    deployment::cancel_held_in(tx, id)?;
    settle(tx, who, &mut mark, automated)
}

/// The removals a [`sweep`] settles: those live before it locks anything. Settling a
/// Project's removal deletes the Project, which takes its plans, so the sweep locks
/// [`Settling::projects`] before any plan. A removal that starts after waits for the
/// next sweep.
pub(crate) struct Settling {
    marks: BTreeSet<RemovalId>,
    pub(crate) projects: BTreeSet<ProjectId>,
}

pub(crate) fn settling(tx: &mut dyn Tx, who: &Actor) -> Result<Settling, RpcError> {
    let mut settling = Settling {
        marks: BTreeSet::new(),
        projects: BTreeSet::new(),
    };
    for mark in mark::unfinished(tx, who)? {
        if let Target::Project(project) = &mark.target {
            settling.projects.insert(project.clone());
        }
        settling.marks.insert(mark.id);
    }
    Ok(settling)
}

impl Settling {
    /// Each of its removals still live, read again under the caller's locks.
    fn live(&self, tx: &mut dyn Tx, who: &Actor) -> Result<Vec<Mark>, RpcError> {
        let live = mark::unfinished(tx, who)?;
        Ok(live
            .into_iter()
            .filter(|mark| self.marks.contains(&mark.id))
            .collect())
    }

    /// Every Environment it settles, which the sweep's caller locks with everything
    /// else it touches before it sweeps.
    pub(crate) fn members(
        &self,
        tx: &mut dyn Tx,
        who: &Actor,
    ) -> Result<Vec<EnvironmentId>, RpcError> {
        let mut members = Vec::new();
        for mark in self.live(tx, who)? {
            members.extend(alive(tx, &mark)?);
        }
        Ok(members)
    }
}

/// Move every removal on, then close each Branch idle past its deadline.
pub(crate) fn sweep(
    tx: &mut dyn Tx,
    who: &Actor,
    settling: &Settling,
) -> Result<Automated, RpcError> {
    let mut automated = Automated::default();
    for mut mark in settling.live(tx, who)? {
        if !mark::unfinished(tx, who)?
            .iter()
            .any(|now| now.id == mark.id)
        {
            continue;
        }
        settle(tx, who, &mut mark, &mut automated)?;
    }
    Ok(automated)
}

/// Admit the removal Deployment of one member under its live mark: Cloud's
/// `Admit::Remove`. The mark is the consent, so nothing asks again.
pub(crate) fn admit(
    tx: &mut dyn Tx,
    who: &Actor,
    admit: &AdmitRemoval,
    trusted: &Trusted,
) -> Result<DeploymentSummary, RpcError> {
    let environment = scope::lock(tx, who, &admit.environment)?;
    let summary = &environment.summary;
    let Some(mut mark) = mark::naming(tx, &summary.id)?.filter(|mark| {
        mark.state == State::Removing
            && (!matches!(&mark.target, Target::Project(_)) || mark.members.contains(&summary.id))
    }) else {
        return Err(error::conflict(
            format!("{} isn't being removed", summary.name),
            FollowUp::Remove {
                project: summary.project.clone(),
                environment: Some(summary.name.clone()),
            }
            .details(),
        ));
    };
    // Two sweeps can find it due at once: the mark admits its removal once. A
    // removal whose row is gone neither runs nor ran.
    let before = match mark
        .evidence
        .get(&summary.id)
        .map(|before| deployment::load(tx, &before.deployment))
    {
        Some(Err(error)) if error.code == RpcErrorCode::NotFound => None,
        loaded => loaded.transpose()?,
    };
    if let Some(removal) = before.map(|before| before.summary) {
        let already = if removal.status == DeploymentStatus::Applied {
            Some("removed")
        } else {
            removal.status.in_flight().then_some("is removing")
        };
        if let Some(already) = already {
            return Err(error::conflict(
                format!("Deployment {} {already} {}", removal.label(), summary.name),
                json!({ "deployment": removal.id }),
            ));
        }
    }
    if let Standing::Unknown = standing(tx, &mark, &environment)? {
        return Err(error::conflict(unknown(&environment), json!({})));
    }
    if let Target::Environment(_) = mark.target {
        guard(tx, &environment)?;
    }
    admit_member(
        tx,
        who,
        (&environment, &admit.id),
        &mut mark,
        trusted,
        false,
    )
}

/// Queue the Deployment that takes one member of `mark` off the Servers. `retry`
/// is a user's own remove: it admits a failed removal again outright.
fn admit_member(
    tx: &mut dyn Tx,
    who: &Actor,
    (environment, deployment_id): (&Environment, &DeploymentId),
    mark: &mut Mark,
    trusted: &Trusted,
    retry: bool,
) -> Result<DeploymentSummary, RpcError> {
    guard_removal(tx, environment)?;
    let id = &environment.summary.id;
    refuse_running(tx, environment)?;
    if !retry {
        stalled(tx, environment, mark, trusted)?;
    }
    let forget = deployment::forgettable(tx, id, trusted)?;
    let review = crate::review::review(tx, environment)?;
    let namespace = deployment::reserve_namespace(tx, who, &environment.summary)?;
    let empty = scope::empty(&environment.working.environment_slug);
    let losses = match forget {
        Some(_) => Vec::new(),
        None => {
            let removed = removed(&review.head.applied, &empty, &namespace)?;
            losses(
                tx,
                who,
                environment,
                removed,
                mark.accepted.get(id),
                trusted,
            )?
        }
    };
    let admitted = admit_taking_everything_off(
        tx,
        who,
        (environment, deployment_id),
        (&review, &losses, namespace),
        trusted,
    )?;
    mark.evidence.insert(
        id.clone(),
        Evidence {
            deployment: admitted.id.clone(),
            servers: trusted.servers,
            // Unseen, the Servers that didn't answer last time still count.
            unanswered: unanswered(trusted).unwrap_or_else(|| {
                mark.evidence
                    .get(id)
                    .map(|before| before.unanswered.clone())
                    .unwrap_or_default()
            }),
        },
    );
    mark::save(tx, who, mark)?;
    if let Some(outcome) = forget {
        return deployment::forget(tx, &admitted.id, outcome);
    }
    Ok(admitted)
}

/// Admit the Deployment `deployment_id` that takes everything `environment` runs off
/// the Servers, deleting the Docker Volumes `losses` names, as `review` saw it.
fn admit_taking_everything_off(
    tx: &mut dyn Tx,
    who: &Actor,
    (environment, deployment_id): (&Environment, &DeploymentId),
    (review, losses, namespace): (&crate::review::Review, &[VolumeLoss], Namespace),
    trusted: &Trusted,
) -> Result<DeploymentSummary, RpcError> {
    let id = &environment.summary.id;
    let frozen = deployment::freeze(
        id,
        &who.organization,
        &scope::empty(&environment.working.environment_slug),
        &deployment::Landing::applied(&review.head.applied),
        deployment::Scope {
            targeting: deployment::Targeting::Full { prune: true },
            retire: &[],
            losses,
        },
        namespace,
        None,
        None,
    )?;
    let admitted = deployment::admit(
        tx,
        who,
        (
            deployment::Admission::New {
                id: deployment_id,
                push: None,
            },
            &[],
            None,
            None,
        ),
        environment,
        deployment::NOTHING,
        &frozen,
    )?;
    deployment::admitted_by_user(tx, &admitted.id, trusted)?;
    Ok(admitted)
}

/// The Servers that didn't answer Cloud now, or None when Cloud didn't look. A
/// failed observation that names no Server didn't look either.
fn unanswered(trusted: &Trusted) -> Option<BTreeSet<ployz_core::MachineId>> {
    let volumes = trusted
        .volumes
        .as_ref()
        .filter(|observed| observed.failure.is_none() || !observed.unanswered.is_empty());
    if volumes.is_none() && trusted.unanswered.is_none() {
        return None;
    }
    Some(
        volumes
            .iter()
            .flat_map(|observed| &observed.unanswered)
            .chain(trusted.unanswered.iter().flatten())
            .cloned()
            .collect(),
    )
}

fn refuse_running(tx: &mut dyn Tx, environment: &Environment) -> Result<(), RpcError> {
    let Some(running) = deployment::in_flight(tx, &environment.summary.id)?.filter(|running| {
        matches!(
            running.status,
            DeploymentStatus::Running | DeploymentStatus::Cancelling
        )
    }) else {
        return Ok(());
    };
    Err(error::conflict(
        format!(
            "Deployment {} is running: wait for it or cancel it before removing {}",
            running.label(),
            environment.summary.name
        ),
        json!({ "deployment": running.id }),
    ))
}

/// Refuse to admit a member whose last removal failed again, unless something
/// changed since that may let it go now: the user removed it again, a Server
/// that didn't answer answers, or a Server left.
fn stalled(
    tx: &mut dyn Tx,
    environment: &Environment,
    mark: &Mark,
    trusted: &Trusted,
) -> Result<(), RpcError> {
    let id = &environment.summary.id;
    let Some(failed) = deployment::latest_removal(tx, id)?
        .filter(|latest| latest.status == DeploymentStatus::Failed)
    else {
        return Ok(());
    };
    let before = mark.evidence.get(id);
    // Silent before it was admitted, or when it ran: a Server silent since admission
    // is in the failure, not the evidence.
    let silent: BTreeSet<_> = before
        .iter()
        .flat_map(|before| before.unanswered.iter().copied())
        .chain(deployment::unanswered_on(tx, &failed.id)?)
        .collect();
    let answers = unanswered(trusted)
        .is_some_and(|fresh| silent.iter().any(|server| !fresh.contains(server)));
    let left = before.is_some_and(
        |before| matches!((before.servers, trusted.servers), (Some(then), Some(now)) if now < then),
    );
    let changed = answers || left;
    if mark.retried > failed.ended_at.unwrap_or(i64::MAX) || changed {
        return Ok(());
    }
    let failed_on = deployment::failed_on(tx, &failed.id)?;
    let reason = failed
        .message
        .clone()
        .unwrap_or_else(|| format!("it failed on {}", failed_on.join(", ")));
    Err(error::conflict(
        format!("Removing {} stalled: {reason}", environment.summary.name),
        FollowUp::Remove {
            project: environment.summary.project.clone(),
            environment: Some(environment.summary.name.clone()),
        }
        .within(json!({ "failed_on": failed_on })),
    ))
}

/// The Docker Volumes this member's removal deletes, held to what its remover
/// accepted against what the Servers report now.
fn losses(
    tx: &mut dyn Tx,
    who: &Actor,
    environment: &Environment,
    removed: Vec<RemovedVolume>,
    accepted: Option<&Accepted>,
    trusted: &Trusted,
) -> Result<Vec<VolumeLoss>, RpcError> {
    let observed = trusted.volumes.as_ref();
    let lenient = |removed: Vec<RemovedVolume>| {
        held(removed.clone(), observed).map_or_else(
            |_| {
                removed
                    .into_iter()
                    .map(|volume| VolumeLoss {
                        volume,
                        deletes: Vec::new(),
                    })
                    .collect()
            },
            |(losses, _)| losses,
        )
    };
    let name = &environment.summary.name;
    match accepted {
        Some(Accepted::Everything { .. }) => Ok(lenient(removed)),
        Some(Accepted::EveryCopy(names)) => {
            if removed.iter().all(|volume| names.contains(&volume.name)) {
                return Ok(lenient(removed));
            }
            let (losses, unanswered) = held(removed, observed)?;
            refuse_unaccepted(name, &losses, |loss| names.contains(&loss.volume.name))?;
            if !unanswered.is_empty() {
                return Err(unobserved(tx, who, &unanswered)?);
            }
            Ok(losses)
        }
        confirmed => {
            let empty = BTreeSet::new();
            let confirmed = match confirmed {
                Some(Accepted::Confirmed(confirmed)) => confirmed,
                _ => &empty,
            };
            let (losses, unanswered) = held(removed, observed)?;
            if !unanswered.is_empty() {
                return Err(unobserved(tx, who, &unanswered)?);
            }
            refuse_unaccepted(name, &losses, |loss| {
                loss.deletes.iter().all(|delete| confirmed.contains(delete))
            })?;
            Ok(losses)
        }
    }
}

fn refuse_unaccepted(
    name: &crate::id::EnvironmentName,
    losses: &[VolumeLoss],
    accepted: impl Fn(&VolumeLoss) -> bool,
) -> Result<(), RpcError> {
    let unaccepted: Vec<&str> = losses
        .iter()
        .filter(|loss| !loss.deletes.is_empty() && !accepted(loss))
        .map(|loss| loss.volume.name.as_str())
        .collect();
    if unaccepted.is_empty() {
        return Ok(());
    }
    Err(error::conflict(
        format!(
            "Removing {name} now deletes data its removal didn't accept ({}): run remove again",
            unaccepted.join(", ")
        ),
        json!({ "volumes": unaccepted }),
    ))
}

fn unobserved(
    tx: &mut dyn Tx,
    who: &Actor,
    unanswered: &[ployz_core::MachineId],
) -> Result<RpcError, RpcError> {
    let asked = unanswered.iter().copied().collect();
    let names = deployment::server_names(tx, &who.organization, Some(&asked))?;
    let waiting_on: Vec<Waiting> = unanswered
        .iter()
        .map(|server| {
            Waiting::on(
                &names,
                *server,
                "It didn't answer whether it holds this data".to_owned(),
            )
        })
        .collect();
    Ok(error::unobserved(
        "Some Servers didn't answer whether they hold this data",
        json!({ "waiting_on": waiting_on }),
    ))
}

/// Ask a human, for `taking_off`, before `environment` comes off the Servers as
/// `review` saw it, as a Deploy that removes the same would ask, or before the Store
/// only forgets what ran when no Server is left.
pub(crate) fn ask_taking_off(
    tx: &mut dyn Tx,
    who: &Actor,
    (environment, review): (&Environment, &crate::review::Review),
    taking_off: (approval::TakingOff<'_>, bool),
    trusted: &Trusted,
) -> Result<(), RpcError> {
    let id = &environment.summary.id;
    let deployed = approval::deployed(&review.head);
    let empty = scope::empty(&environment.working.environment_slug);
    let effects = approval::effects_of(tx, (id, &review.head), (&deployed, &empty))?;
    let gate = approval::Gate::new(trusted);
    approval::approve_shut_down(who, taking_off, review, &effects, &gate)
}

/// Take an Environment off the Servers and keep it: a Server's shutdown. It
/// writes no mark, and asks a human as a Deploy that removes the same would.
pub(crate) fn shut_down(
    tx: &mut dyn Tx,
    who: &Actor,
    admit: &ShutDown,
    trusted: &Trusted,
) -> Result<DeploymentSummary, RpcError> {
    let environment = scope::lock(tx, who, &admit.environment)?;
    trusted.writes(&environment.summary.id)?;
    guard_removal(tx, &environment)?;
    refuse_running(tx, &environment)?;
    let id = &environment.summary.id;
    let forget = deployment::forgettable(tx, id, trusted)?;
    let review = crate::review::review(tx, &environment)?;
    // A shut-down consumes no draft, so whether its pull requests merged doesn't
    // matter: no version is needed, a stale one is still refused.
    if let Some(version) = admit.version.as_deref() {
        crate::review::check(&review, Some(version))?;
    }
    let namespace = deployment::reserve_namespace(tx, who, &environment.summary)?;
    let empty = scope::empty(&environment.working.environment_slug);
    let losses = match forget {
        Some(_) => Vec::new(),
        None => crate::review::destructive(
            tx,
            who,
            &review,
            (
                &empty,
                &namespace,
                crate::review::Shipping::Deploy {
                    services: &[],
                    upload: None,
                },
            ),
            (admit.version.as_deref(), &admit.accept_volume_loss, &[]),
            trusted.volumes.as_ref(),
        )?,
    };
    // Nothing on a Server to take off asks nothing, but a carried yes is still weighed.
    if forget.is_none() || trusted.approval.carried() {
        ask_taking_off(
            tx,
            who,
            (&environment, &review),
            (
                approval::TakingOff::ShutDown,
                forget == Some(Outcome::Forgotten),
            ),
            trusted,
        )?;
    }
    let admitted = admit_taking_everything_off(
        tx,
        who,
        (&environment, &admit.id),
        (&review, &losses, namespace),
        trusted,
    )?;
    if let Some(outcome) = forget {
        return deployment::forget(tx, &admitted.id, outcome);
    }
    Ok(admitted)
}
