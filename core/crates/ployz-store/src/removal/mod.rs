//! Removal: the Store owns taking an Environment or a whole Project off the
//! Servers and out of the Store.
//!
//! [`Remove`] reviews once what the removal deletes, asks once, and writes a mark.
//! The mark is the authority from then on: [`due`] lists what to take off the
//! Servers next, `Admit::Remove` takes it off under the mark without asking again,
//! and the sweep deletes the target once nothing of it runs. A Project's Default
//! Environment comes off last.
//!
//! A removal with nothing new to try reports stalled with its reason; nothing
//! retries it on a timer.

mod due;
pub(crate) mod mark;
mod review;

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::{MachineId, RpcError, RpcErrorCode, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;

pub use self::due::{Due, DueQuery};
pub(crate) use self::due::{admit, close, settling, sweep};
pub(crate) use self::due::{ask_taking_off, due, shut_down};
use self::mark::{Accepted, Closed, Mark, State};
pub use self::review::{ConsentedQuery, ConsentedView};
pub(crate) use self::review::{Deletes, consented, review};
use crate::deployment::loss::{VolumeLoss, held, removed};
use crate::deployment::{self, DeploymentStatus, DeploymentSummary};
use crate::digest::short_digest;
use crate::error::{self, Accept, Confirmation};
use crate::followup::{FollowUp, Place};
use crate::id::{
    ApprovalDigest, DeploymentId, EnvironmentId, EnvironmentName, ProjectId, ProjectName,
    RemovalId, VolumeName,
};
use crate::review::{ApprovalRequired, ApprovalSubject, DestructiveEffect, approval};
use crate::scope::{self, Environment, EnvironmentRef, EnvironmentSummary};
use crate::storage::Tx;
use crate::teardown::{EnvironmentRemoval, RemovedBecause};
use crate::trusted::Approval;
use crate::{Actor, Trusted};

/// Take an Environment, or a whole Project, off the Servers and out of the Store.
/// It asks once for everything it deletes, then goes on without asking again.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Remove {
    pub project: ProjectName,
    /// One Environment of the Project; none removes the Project.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub environment: Option<EnvironmentName>,
    /// The version a `confirmation_required` refusal handed back.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub version: Option<String>,
    /// Deployed Volumes whose data this may delete, by Environment and name.
    #[serde(default)]
    #[ts(as = "Option<BTreeMap<EnvironmentName, Vec<VolumeName>>>", optional)]
    pub accept_volume_loss: BTreeMap<EnvironmentName, Vec<VolumeName>>,
    /// Volumes whose every copy may go, wherever one turns up: a Server that didn't
    /// answer may hold one.
    #[serde(default)]
    #[ts(as = "Option<BTreeMap<EnvironmentName, Vec<VolumeName>>>", optional)]
    pub every_copy: BTreeMap<EnvironmentName, Vec<VolumeName>>,
}

/// Stop removing an Environment or a Project: what is running is cancelled, and
/// nothing closes it again on its own until it is reopened or pushed to.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CancelRemoval {
    pub project: ProjectName,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub environment: Option<EnvironmentName>,
}

/// Delete an Environment or a Project in Trash for good now, instead of when its
/// time there is up. Whatever of it is still on the Servers comes off first.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct DeleteNow {
    pub project: ProjectName,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub environment: Option<EnvironmentName>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct TrashQuery {}

/// What is in Trash, newest first.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct TrashView {
    pub entries: Vec<Trashed>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Trashed {
    pub project: ProjectName,
    /// None when the whole Project is in Trash.
    pub environment: Option<EnvironmentName>,
    /// When it was deleted, in Unix seconds.
    #[ts(type = "number")]
    pub deleted_at: i64,
    /// When Trash deletes it for good, in Unix seconds.
    #[ts(type = "number")]
    pub deletes_at: i64,
    /// Whether its removal is still taking it off the Servers.
    pub removing: bool,
}

/// A removal stopped, with the Deployments it cancelled.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RemovalCancelled {
    pub project: ProjectName,
    pub environment: Option<EnvironmentName>,
    pub cancelled: Vec<DeploymentId>,
}

/// Where a removal stands.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "removal", rename_all = "snake_case")]
pub enum Removal {
    /// Gone from the Servers and the Store.
    Removed { residuals: Vec<Residual> },
    /// Gone from the Servers and waiting in Trash, where a person can restore it
    /// until `deletes_at`, in Unix seconds.
    Trashed {
        id: RemovalId,
        #[ts(type = "number")]
        deletes_at: i64,
        residuals: Vec<Residual>,
    },
    /// Still on the Servers: what is left, and the Servers it waits on. `id` reads
    /// what it left on old servers once it is gone.
    Removing {
        id: RemovalId,
        left: Vec<Left>,
        waiting_on: Vec<Waiting>,
    },
}

/// Read what a finished removal left on old servers, by the `id` it was removing
/// under.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RemovedQuery {
    pub id: RemovalId,
}

/// What a finished removal left on old servers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RemovedView {
    pub residuals: Vec<Residual>,
    /// When Trash deletes it for good, in Unix seconds, while it waits there.
    #[serde(default)]
    #[ts(type = "number | null")]
    pub deletes_at: Option<i64>,
}

/// An Environment a removal hasn't taken off the Servers yet.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Left {
    pub environment: EnvironmentSummary,
    /// The Deployment taking it off, once one is admitted.
    pub deployment: Option<DeploymentSummary>,
    pub status: LeftStatus,
    /// Why it waits or stalled; users read it.
    pub why: Option<String>,
    pub services: Vec<ServiceName>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LeftStatus {
    Removing,
    /// Another Environment comes off first.
    WaitingTurn,
    /// Its removal failed, and nothing changed since that would make it go now.
    Stalled,
}

/// A Server a removal waits on, and what fixes that.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Waiting {
    /// The Server's name, or its Machine ID when no Deployment here named it.
    pub server: String,
    /// None from a Store older than this field, whose `server` is the Machine ID.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub server_id: Option<MachineId>,
    pub why: String,
    pub fix: Fix,
}

impl Waiting {
    /// Waiting on `machine`, by the name `names` has for it, because of `why`.
    pub(crate) fn on(names: &BTreeMap<MachineId, String>, machine: MachineId, why: String) -> Self {
        Self {
            server: names
                .get(&machine)
                .cloned()
                .unwrap_or_else(|| machine.to_string()),
            server_id: Some(machine),
            why,
            fix: Fix::ServerRemove {
                server: machine.to_string(),
            },
        }
    }
}

/// What a caller does about a refusal or a wait.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Fix {
    UseCloud,
    ConnectServers,
    OpenDashboard { page: String },
    UpdateClient,
    ServerRemove { server: String },
}

/// An Environment that came off only in configuration: no Server was left to take
/// its Services off, so whatever ran them may still run them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Residual {
    pub environment: EnvironmentName,
    pub services: Vec<ServiceName>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Target {
    Environment(EnvironmentId),
    Project(ProjectId),
}

fn show(project: &ProjectName, environment: &EnvironmentName) -> FollowUp {
    FollowUp::ShowEnvironment {
        place: Place {
            project: project.clone(),
            environment: environment.clone(),
        },
    }
}

/// One member's review: what taking it off the Servers deletes.
struct Reviewed {
    environment: Environment,
    base: String,
    effects: BTreeSet<DestructiveEffect>,
    losses: Vec<VolumeLoss>,
    unanswered: Vec<MachineId>,
    every_copy: BTreeSet<VolumeName>,
    accept: BTreeSet<VolumeName>,
    diff: crate::DiffView,
}

impl Reviewed {
    fn lost(&self) -> impl Iterator<Item = &VolumeLoss> {
        self.losses.iter().filter(|loss| !loss.deletes.is_empty())
    }

    /// The Volumes an unanswered Server may hold that `every_copy` doesn't cover.
    fn uncovered(&self, every_copy: &BTreeSet<VolumeName>) -> Vec<VolumeName> {
        if self.unanswered.is_empty() {
            return Vec::new();
        }
        self.losses
            .iter()
            .map(|loss| loss.volume.name.clone())
            .filter(|name| !every_copy.contains(name))
            .collect()
    }

    fn destructive(&self) -> bool {
        !self.effects.is_empty() || self.lost().next().is_some() || !self.unanswered.is_empty()
    }

    fn binding(&self, who: &Actor, every_copy: &BTreeSet<VolumeName>) -> String {
        let lost: Vec<&VolumeLoss> = self.lost().collect();
        short_digest(
            &json!({
                "organization": who.organization,
                "environment": self.environment.summary.id,
                "volumes": lost,
                "every_copy": every_copy,
                "unanswered": self.unanswered,
                "effects": self.effects,
            })
            .to_string(),
        )
    }

    /// Whether `given` already accepts everything this member's removal deletes,
    /// and every copy the caller now gives up.
    fn within(&self, given: &Accepted) -> bool {
        match given {
            Accepted::Everything { .. } => true,
            Accepted::EveryCopy(names) => {
                self.every_copy.is_subset(names)
                    && self.lost().all(|loss| names.contains(&loss.volume.name))
            }
            Accepted::Confirmed(deletes) => {
                self.every_copy.is_empty()
                    && self
                        .lost()
                        .all(|loss| loss.deletes.iter().all(|delete| deletes.contains(delete)))
            }
        }
    }

    fn accepted(&self) -> Accepted {
        if self.every_copy.is_empty() {
            Accepted::Confirmed(self.lost().flat_map(|loss| loss.deletes.clone()).collect())
        } else {
            Accepted::EveryCopy(self.every_copy.union(&self.accept).cloned().collect())
        }
    }
}

pub(crate) fn remove(
    tx: &mut dyn Tx,
    who: &Actor,
    remove: &Remove,
    trusted: &Trusted,
) -> Result<Removal, RpcError> {
    let project = scope::project(tx, who, Some(&remove.project)).map_err(|refused| {
        match refused.code == RpcErrorCode::NotFound {
            true => error::not_found(refused.message, FollowUp::ProjectList.details()),
            false => refused,
        }
    })?;
    scope::lock_project(tx, &project.id)?;
    let (target, target_name, members) = match &remove.environment {
        Some(name) => {
            let environment = scope::lock(
                tx,
                who,
                &EnvironmentRef {
                    project: Some(project.name.clone()),
                    environment: Some(name.clone()),
                },
            )?;
            guard(tx, &environment)?;
            (
                Target::Environment(environment.summary.id.clone()),
                format!("{}/{}", project.name, name),
                vec![environment],
            )
        }
        None => {
            // Removing the Project deletes its plans once nothing of it runs.
            crate::pull_request::preview::lock_project_plans(tx, &project.id)?;
            let mut members = Vec::new();
            for member in scope::members(tx, &project.id)? {
                members.push(scope::lock_id(tx, who, &member.id)?);
            }
            (
                Target::Project(project.id.clone()),
                project.name.to_string(),
                members,
            )
        }
    };
    if mark::of(tx, &target)?.is_some_and(|mark| mark.state == State::Trashed) {
        return Err(error::conflict(
            format!("{target_name} is already in Trash"),
            json!({}),
        ));
    }
    let names: Vec<&EnvironmentName> = members.iter().map(|member| &member.summary.name).collect();
    if let Some(unknown) = remove
        .accept_volume_loss
        .keys()
        .chain(remove.every_copy.keys())
        .find(|name| !names.contains(name))
    {
        return Err(error::invalid(
            format!("This removes no Environment named {unknown}"),
            error::valid(&names),
        ));
    }
    let mut reviews = Vec::new();
    for environment in members {
        let id = environment.summary.id.clone();
        if deployment::on_servers(tx, &id)?.is_none()
            || deployment::forgettable(tx, &id, trusted)?.is_some()
        {
            continue;
        }
        let name = environment.summary.name.clone();
        let consent = |given: &BTreeMap<EnvironmentName, Vec<VolumeName>>| {
            given
                .get(&name)
                .into_iter()
                .flatten()
                .cloned()
                .collect::<BTreeSet<_>>()
        };
        let (accept, every_copy) = (
            consent(&remove.accept_volume_loss),
            consent(&remove.every_copy),
        );
        reviews.push(review_member(
            tx,
            who,
            environment,
            (accept, every_copy),
            trusted,
        )?);
    }
    refuse_unanswered(tx, who, remove, &reviews, &target)?;
    // A removal under way holds its remover's consent, and nothing deploys
    // meanwhile: running it again needs no new version unless it now deletes
    // more or gives up more copies. Each run still waits on a human's approval
    // when Cloud asks for one.
    let held = mark::of(tx, &target)?.is_some_and(|live| {
        live.state == State::Removing
            && reviews.iter().all(|reviewed| {
                live.accepted
                    .get(&reviewed.environment.summary.id)
                    .is_some_and(|accepted| reviewed.within(accepted))
            })
    });
    let version = version(who, &target, &reviews, |reviewed| {
        reviewed.every_copy.clone()
    });
    if !held {
        confirm(remove, &reviews, &version)?;
    }
    // A carried yes is weighed even when nothing is left to take off; its ask still
    // carries the Environment's diff, as every other removal ask does.
    let unreviewed = match (&target, reviews.is_empty() && trusted.approval.carried()) {
        (Target::Environment(id), true) => {
            let environment = scope::load_by_id(tx, id)?;
            Some(crate::review::review(tx, &environment)?.view)
        }
        _ => None,
    };
    let qualified = matches!(target, Target::Project(_));
    gate(
        who,
        "remove",
        &target,
        &version,
        reviews
            .iter()
            .flat_map(|reviewed| {
                let environment = &reviewed.environment.summary.name;
                reviewed.effects.iter().cloned().map(move |mut effect| {
                    if qualified && !effect.name.is_empty() {
                        effect.name = format!("{environment}/{}", effect.name);
                    }
                    effect
                })
            })
            .collect(),
        &trusted.approval,
        || {
            let diffs: BTreeMap<&EnvironmentName, &crate::DiffView> = reviews
                .iter()
                .map(|reviewed| (&reviewed.environment.summary.name, &reviewed.diff))
                .collect();
            match &target {
                Target::Environment(_) => {
                    json!(diffs.values().next().copied().or(unreviewed.as_ref()))
                }
                Target::Project(_) => json!(diffs),
            }
        },
    )?;
    let accepted: BTreeMap<EnvironmentId, Accepted> = reviews
        .iter()
        .map(|reviewed| (reviewed.environment.summary.id.clone(), reviewed.accepted()))
        .collect();
    mark::clear_tombstone(tx, &target)?;
    let mut mark = match mark::of(tx, &target)? {
        Some(mut live) => {
            if !held {
                live.accepted = accepted;
            }
            live.retried = crate::storage::now();
            live
        }
        None => {
            let members = match &target {
                Target::Environment(id) => vec![id.clone()],
                Target::Project(id) => scope::members(tx, id)?
                    .into_iter()
                    .map(|member| member.id)
                    .collect(),
            };
            let kept = trash_seconds(tx, &target, trusted)?;
            Mark::new(who, (target, target_name), members, accepted).kept_for(kept)
        }
    };
    mark::save(tx, who, &mark)?;
    let waiting_on = waiting_on(tx, who, &reviews, trusted, &mark.target_name)?;
    due::go_on(tx, who, &mut mark, trusted, waiting_on)
}

fn trash_seconds(
    tx: &mut dyn Tx,
    target: &Target,
    trusted: &Trusted,
) -> Result<Option<i64>, RpcError> {
    Ok(match target {
        Target::Environment(id) if crate::pr_environment::of(tx, id)?.is_some() => None,
        Target::Environment(_) | Target::Project(_) => trusted.trash,
    })
}

/// The Servers a removal waits on: each one that didn't answer whether it holds a
/// Volume it deletes, then, while any of it is still on the Servers, each one that
/// didn't answer Cloud, since a removal Deployment fails while one is silent.
fn waiting_on(
    tx: &mut dyn Tx,
    who: &Actor,
    reviews: &[Reviewed],
    trusted: &Trusted,
    target: &str,
) -> Result<Vec<Waiting>, RpcError> {
    let silent = match reviews.is_empty() {
        true => &[][..],
        false => trusted.unanswered.as_deref().unwrap_or_default(),
    };
    let unanswered = reviews.iter().flat_map(|reviewed| &reviewed.unanswered);
    let asked = unanswered.chain(silent).copied().collect();
    let names = &deployment::server_names(tx, &who.organization, Some(&asked))?;
    let mut waiting: Vec<Waiting> = reviews
        .iter()
        .flat_map(|reviewed| {
            let holds = reviewed
                .losses
                .iter()
                .map(|loss| loss.volume.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            reviewed.unanswered.iter().map(move |machine| {
                Waiting::on(
                    names,
                    *machine,
                    format!("It didn't answer whether it holds {holds}"),
                )
            })
        })
        .collect();
    for machine in silent {
        if waiting
            .iter()
            .all(|waiting| waiting.server_id != Some(*machine))
        {
            waiting.push(Waiting::on(
                names,
                *machine,
                format!("It didn't answer, so {target} can't come off it yet"),
            ));
        }
    }
    Ok(waiting)
}

fn review_member(
    tx: &mut dyn Tx,
    who: &Actor,
    environment: Environment,
    (accept, every_copy): (BTreeSet<VolumeName>, BTreeSet<VolumeName>),
    trusted: &Trusted,
) -> Result<Reviewed, RpcError> {
    let id = &environment.summary.id;
    let review = crate::review::review(tx, &environment)?;
    let namespace = deployment::reserve_namespace(tx, who, &environment.summary)?;
    let empty = scope::empty(&environment.working.environment_slug);
    let deployed = approval::deployed(&review.head);
    let effects = approval::effects_of(tx, (id, &review.head), (&deployed, &empty))?;
    let removed = removed(&review.head.applied, &empty, &namespace)?;
    let names: Vec<&VolumeName> = removed.iter().map(|volume| &volume.name).collect();
    if let Some(unknown) = accept
        .iter()
        .chain(&every_copy)
        .find(|name| !names.contains(name))
    {
        return Err(error::invalid(
            format!(
                "Removing {} deletes no Volume named {unknown}",
                environment.summary.name
            ),
            error::valid(&names),
        ));
    }
    let (losses, unanswered) = held(removed, trusted.volumes.as_ref())?;
    Ok(Reviewed {
        base: review.view.version.clone(),
        diff: review.view,
        environment,
        effects,
        losses,
        unanswered,
        every_copy,
        accept,
    })
}

/// Refuse, writing nothing, while a Server that didn't answer may hold a Volume
/// the caller didn't give up every copy of.
fn refuse_unanswered(
    tx: &mut dyn Tx,
    who: &Actor,
    remove: &Remove,
    reviews: &[Reviewed],
    target: &Target,
) -> Result<(), RpcError> {
    let uncovered: Vec<(&Reviewed, Vec<VolumeName>)> = reviews
        .iter()
        .map(|reviewed| (reviewed, reviewed.uncovered(&reviewed.every_copy)))
        .filter(|(_, uncovered)| !uncovered.is_empty())
        .collect();
    if uncovered.is_empty() {
        return Ok(());
    }
    let unanswered = uncovered
        .iter()
        .flat_map(|(reviewed, _)| &reviewed.unanswered);
    let asked = unanswered.copied().collect();
    let names = &deployment::server_names(tx, &who.organization, Some(&asked))?;
    let waiting_on: Vec<Waiting> = uncovered
        .iter()
        .flat_map(|(reviewed, volumes)| {
            let volumes = volumes
                .iter()
                .map(VolumeName::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            reviewed.unanswered.iter().map(move |machine| {
                Waiting::on(
                    names,
                    *machine,
                    format!(
                        "It didn't answer whether it holds {volumes} of {}",
                        reviewed.environment.summary.name
                    ),
                )
            })
        })
        .collect();
    let all_of = |reviewed: &Reviewed| -> BTreeSet<VolumeName> {
        reviewed
            .losses
            .iter()
            .map(|loss| loss.volume.name.clone())
            .collect()
    };
    let version = version(who, target, reviews, |reviewed| {
        if reviewed.unanswered.is_empty() {
            reviewed.every_copy.clone()
        } else {
            all_of(reviewed)
        }
    });
    let every_copy: BTreeMap<&EnvironmentName, BTreeSet<VolumeName>> = reviews
        .iter()
        .filter(|reviewed| !reviewed.unanswered.is_empty())
        .map(|reviewed| (&reviewed.environment.summary.name, all_of(reviewed)))
        .collect();
    let accept: BTreeMap<&EnvironmentName, Vec<&VolumeName>> = reviews
        .iter()
        .map(|reviewed| {
            (
                &reviewed.environment.summary.name,
                reviewed
                    .lost()
                    .map(|loss| &loss.volume.name)
                    .collect::<Vec<_>>(),
            )
        })
        .filter(|(_, lost)| !lost.is_empty())
        .collect();
    Err(error::unobserved(
        "Some Servers didn't answer whether they hold this data, so nothing was removed. \
         Remove those Servers, or give up every copy of it wherever one turns up",
        json!({
            "waiting_on": waiting_on,
            "every_copy": {
                "tool": "remove",
                "input": {
                    "project": remove.project,
                    "environment": remove.environment,
                    "accept_volume_loss": accept,
                    "every_copy": every_copy,
                    "version": version,
                },
            },
        }),
    ))
}

/// What a confirmation binds: an Environment's review version and binding, or for
/// a Project a digest over every member's.
fn version(
    who: &Actor,
    target: &Target,
    reviews: &[Reviewed],
    every_copy: impl Fn(&Reviewed) -> BTreeSet<VolumeName>,
) -> String {
    match (target, reviews) {
        (Target::Environment(_), [reviewed]) => {
            format!(
                "{}:{}",
                reviewed.base,
                reviewed.binding(who, &every_copy(reviewed))
            )
        }
        (Target::Environment(id), _) => id.to_string(),
        (Target::Project(id), _) => {
            let bindings: BTreeMap<&EnvironmentId, (&str, String)> = reviews
                .iter()
                .map(|reviewed| {
                    (
                        &reviewed.environment.summary.id,
                        (
                            reviewed.base.as_str(),
                            reviewed.binding(who, &every_copy(reviewed)),
                        ),
                    )
                })
                .collect();
            format!(
                "{id}:{}",
                short_digest(&json!({ "project": id, "members": bindings }).to_string())
            )
        }
    }
}

/// Refuse a destructive removal unless it passes the version its refusal handed
/// back and accepts each lost Volume by name.
fn confirm(remove: &Remove, reviews: &[Reviewed], version: &str) -> Result<(), RpcError> {
    if !reviews.iter().any(Reviewed::destructive) {
        return Ok(());
    }
    let unaccepted = reviews.iter().any(|reviewed| {
        reviewed.lost().any(|loss| {
            !reviewed.accept.contains(&loss.volume.name)
                && !reviewed.every_copy.contains(&loss.volume.name)
        })
    });
    if remove.version.as_deref() == Some(version) && !unaccepted {
        return Ok(());
    }
    let lost: BTreeMap<&EnvironmentName, Vec<&VolumeLoss>> = reviews
        .iter()
        .map(|reviewed| {
            (
                &reviewed.environment.summary.name,
                reviewed.lost().collect(),
            )
        })
        .filter(|(_, lost): &(_, Vec<_>)| !lost.is_empty())
        .collect();
    let accept: BTreeMap<&EnvironmentName, Vec<&VolumeName>> = lost
        .iter()
        .map(|(name, lost)| (*name, lost.iter().map(|loss| &loss.volume.name).collect()))
        .collect();
    let effects: BTreeSet<&DestructiveEffect> = reviews
        .iter()
        .flat_map(|reviewed| &reviewed.effects)
        .collect();
    let deletes = effects
        .iter()
        .map(|effect| effect.describe())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(", ");
    let by_environment: BTreeMap<&EnvironmentName, &BTreeSet<DestructiveEffect>> = reviews
        .iter()
        .filter(|reviewed| !reviewed.effects.is_empty())
        .map(|reviewed| (&reviewed.environment.summary.name, &reviewed.effects))
        .collect();
    let stale = remove
        .version
        .as_deref()
        .is_some_and(|given| given != version);
    let (changed, pass) = match stale {
        true => (
            "This changed since that version, so nothing was removed. ",
            "Pass the new version",
        ),
        false => ("", "Pass the version"),
    };
    let ask = match lost.is_empty() {
        true => format!("{pass} to go ahead"),
        false => format!("{pass} and accept each lost Volume by name to go ahead"),
    };
    Err(Confirmation {
        volumes: json!(lost),
        accept: Some(Accept::ByEnvironment(
            accept
                .into_iter()
                .map(|(environment, names)| {
                    (environment.clone(), names.into_iter().cloned().collect())
                })
                .collect(),
        )),
        version: Some(version.to_owned()),
        effects: Some(effects.iter().map(|effect| (*effect).clone()).collect()),
        effects_by_environment: Some(
            by_environment
                .into_iter()
                .map(|(environment, effects)| {
                    (environment.clone(), effects.iter().cloned().collect())
                })
                .collect(),
        ),
        ..Confirmation::default()
    }
    .refuse(format!("{changed}Removing this will {deletes}. {ask}")))
}

/// Ask a human once for everything a removal deletes, bound to `command`, so an
/// approval for a removal never runs a shutdown.
pub(crate) fn gate(
    who: &Actor,
    command: &str,
    target: &Target,
    version: &str,
    effects: BTreeSet<DestructiveEffect>,
    approval: &Approval,
    diff: impl FnOnce() -> Value,
) -> Result<(), RpcError> {
    if matches!(approval, Approval::NotRequired) || (effects.is_empty() && !approval.carried()) {
        return Ok(());
    }
    let digest = match target {
        Target::Environment(id) => approval::approval_digest(who, command, id, version, &effects),
        Target::Project(id) => project_digest(who, command, id, version, &effects),
    };
    if matches!(approval, Approval::Approved(approved) if *approved == digest) {
        return Ok(());
    }
    let asked = effects
        .iter()
        .map(DestructiveEffect::describe)
        .collect::<Vec<_>>()
        .join(", ");
    let message = match asked.is_empty() {
        true => "A human must approve this removal first.".to_owned(),
        false => format!("A human must approve this first: {asked}"),
    };
    Err(error::approval_required(
        message,
        &ApprovalRequired {
            id: None,
            digest: digest.to_string(),
            effects: effects.into_iter().collect(),
            subject: ApprovalSubject::Diff(diff()),
            organization: None,
            prunes: false,
            dropped: Vec::new(),
            redeploy: None,
            services: Vec::new(),
        },
    ))
}

#[cfg(test)]
#[path = "gate_tests.rs"]
mod gate_tests;

fn project_digest(
    who: &Actor,
    command: &str,
    project: &ProjectId,
    version: &str,
    effects: &BTreeSet<DestructiveEffect>,
) -> ApprovalDigest {
    let bound = json!({
        "organization": who.organization,
        "command": command,
        "project": project,
        "effects": effects,
    });
    ApprovalDigest::bind(version, &bound)
}

pub(crate) fn cancel_removal(
    tx: &mut dyn Tx,
    who: &Actor,
    cancel: &CancelRemoval,
) -> Result<RemovalCancelled, RpcError> {
    let project = scope::project(tx, who, Some(&cancel.project))?;
    scope::lock_project(tx, &project.id)?;
    let target = match &cancel.environment {
        Some(name) => Target::Environment(
            scope::lock(
                tx,
                who,
                &EnvironmentRef {
                    project: Some(project.name.clone()),
                    environment: Some(name.clone()),
                },
            )?
            .summary
            .id,
        ),
        None => Target::Project(project.id.clone()),
    };
    if let Target::Environment(id) = &target
        && crate::pull_request::preview::closing(tx, id)?
    {
        return Err(error::conflict(
            "A preview's removal can't be cancelled: its Server may have closed it already. \
             Its pull request opens a new one.",
            json!({}),
        ));
    }
    let name = cancel.environment.as_ref().map_or_else(
        || project.name.to_string(),
        |name| format!("{}/{name}", project.name),
    );
    let Some(mut mark) = mark::of(tx, &target)?.filter(|mark| mark.state != State::Cancelled)
    else {
        return Err(error::conflict(
            format!("{name} isn't being removed"),
            json!({}),
        ));
    };
    if mark
        .deletes_at
        .is_some_and(|deletes_at| deletes_at <= crate::storage::now())
    {
        return Err(error::conflict(
            format!("{name} was deleted for good"),
            json!({}),
        ));
    }
    if matches!(target, Target::Environment(_))
        && let Some(parent) = mark::of(tx, &Target::Project(project.id.clone()))?
            .filter(|parent| parent.state != State::Cancelled)
    {
        return Err(error::conflict(
            format!("Project {} {}", project.name, whereabouts(&parent)),
            json!({}),
        ));
    }
    let cancelled = stop(tx, who, &mut mark, None)?;
    Ok(RemovalCancelled {
        project: project.name,
        environment: cancel.environment.clone(),
        cancelled,
    })
}

pub(crate) fn delete_now(
    tx: &mut dyn Tx,
    who: &Actor,
    delete: &DeleteNow,
    trusted: &Trusted,
) -> Result<Removal, RpcError> {
    let project = scope::project(tx, who, Some(&delete.project))?;
    scope::lock_project(tx, &project.id)?;
    let (target, name) = match &delete.environment {
        Some(name) => {
            let environment = scope::lock(
                tx,
                who,
                &EnvironmentRef {
                    project: Some(project.name.clone()),
                    environment: Some(name.clone()),
                },
            )?;
            (
                Target::Environment(environment.summary.id),
                format!("{}/{name}", project.name),
            )
        }
        None => {
            crate::pull_request::preview::lock_project_plans(tx, &project.id)?;
            for member in scope::members(tx, &project.id)? {
                scope::lock_id(tx, who, &member.id)?;
            }
            (
                Target::Project(project.id.clone()),
                project.name.to_string(),
            )
        }
    };
    let Some(mut mark) = mark::of(tx, &target)?
        .filter(|mark| mark.state != State::Cancelled && mark.deletes_at.is_some())
    else {
        return Err(error::conflict(format!("{name} isn't in Trash"), json!({})));
    };
    if mark.state != State::Trashed {
        return Err(error::conflict(
            format!("{name} is still coming off your servers. Delete it once it's off them."),
            json!({}),
        ));
    }
    let now = crate::storage::now();
    mark::expire(tx, &mark.id, now)?;
    mark.deletes_at = Some(now);
    due::go_on(tx, who, &mut mark, trusted, Vec::new())
}

pub(crate) fn trash(tx: &mut dyn Tx, who: &Actor) -> Result<TrashView, RpcError> {
    let mut entries = Vec::new();
    for mark in mark::in_trash(tx, who)? {
        let Some(deletes_at) = mark.deletes_at else {
            continue;
        };
        let (project, environment) = match &mark.target {
            Target::Environment(id) => {
                let environment = scope::load_by_id(tx, id)?.summary;
                (environment.project, Some(environment.name))
            }
            Target::Project(id) => (project_name(tx, id)?, None),
        };
        entries.push(Trashed {
            project,
            environment,
            deleted_at: mark.at,
            deletes_at,
            removing: mark.state == State::Removing,
        });
    }
    Ok(TrashView { entries })
}

fn project_name(tx: &mut dyn Tx, id: &ProjectId) -> Result<ProjectName, RpcError> {
    tx.query(
        "SELECT name FROM config_project WHERE id = ?1",
        &[id.as_str().into()],
    )?
    .first()
    .ok_or_else(|| error::corrupt("Removal Project"))?
    .parse::<ProjectName>(0, "Project")
}

/// Cancel a Deployment. Cancelling one that removes a marked target stops the
/// whole removal, as [`cancel_removal`] does. A carried yes must match this cancel.
pub(crate) fn cancel(
    tx: &mut dyn Tx,
    who: &Actor,
    id: &DeploymentId,
    trusted: &Trusted,
) -> Result<DeploymentSummary, RpcError> {
    let environment = deployment::owned(tx, who, id)?.summary.environment_id;
    scope::lock_project_of(tx, &environment)?;
    let mut stopping = vec![environment.clone()];
    if let Some(mark) = mark::naming(tx, &environment)? {
        stopping.extend(due::alive(tx, &mark)?);
    }
    scope::lock_all(tx, stopping)?;
    let summary = deployment::owned(tx, who, id)?.summary;
    let stops = matches!(
        summary.status,
        DeploymentStatus::WaitingForCi | DeploymentStatus::Queued | DeploymentStatus::Running
    );
    if stops && trusted.approval.carried() {
        approval::approve_cancel(tx, who, &summary, trusted)?;
    }
    let cancelled = deployment::cancel(tx, who, id)?;
    // A preview's removal goes on: the sweep admits it again.
    if cancelled.remove
        && !crate::pull_request::preview::closing(tx, &cancelled.environment_id)?
        && let Some(mut mark) = mark::naming(tx, &cancelled.environment_id)?
            .filter(|mark| mark.state == State::Removing)
    {
        stop(tx, who, &mut mark, Some(id))?;
    }
    Ok(cancelled)
}

/// Leave `mark` a tombstone and cancel every removal of its members still in
/// flight but `except`.
fn stop(
    tx: &mut dyn Tx,
    who: &Actor,
    mark: &mut Mark,
    except: Option<&DeploymentId>,
) -> Result<Vec<DeploymentId>, RpcError> {
    let mut cancelled = Vec::new();
    let members = due::alive(tx, mark)?;
    scope::lock_all(tx, members.iter().cloned())?;
    for member in members {
        scope::lock_id(tx, who, &member)?;
        if let Some(running) = deployment::in_flight(tx, &member)?
            .filter(|running| running.remove && Some(&running.id) != except)
        {
            deployment::cancel(tx, who, &running.id)?;
            cancelled.push(running.id);
        }
    }
    mark.state = State::Cancelled;
    mark::save(tx, who, mark)?;
    Ok(cancelled)
}

pub(crate) fn marked(tx: &mut dyn Tx, environment: &Environment) -> Result<(), RpcError> {
    let Some(mark) = mark::naming(tx, &environment.summary.id)? else {
        return Ok(());
    };
    let summary = &environment.summary;
    Err(error::conflict(
        format!("{} {}", summary.name, whereabouts(&mark)),
        show(&summary.project, &summary.name).details(),
    ))
}

pub(crate) fn unless_trashed(tx: &mut dyn Tx, environment: &Environment) -> Result<(), RpcError> {
    if !mark::trashed_naming(tx, &environment.summary.id)? {
        return Ok(());
    }
    let summary = &environment.summary;
    Err(error::conflict(
        format!("{} {}", summary.name, whereabouts_of(State::Trashed)),
        show(&summary.project, &summary.name).details(),
    ))
}

fn whereabouts(mark: &Mark) -> &'static str {
    whereabouts_of(mark.state)
}

fn whereabouts_of(state: State) -> &'static str {
    match state {
        State::Trashed => "is in Trash: restore it first",
        State::Removing | State::Cancelled => "is being removed",
    }
}

pub(crate) fn trashed(tx: &mut dyn Tx, target: Target) -> Result<bool, RpcError> {
    Ok(mark::of(tx, &target)?.is_some_and(|mark| mark.state == State::Trashed))
}

/// Refuse to add an Environment to a Project being removed. Takes the Project
/// lock, which `remove` holds while it freezes the Project's members.
pub(crate) fn project_marked(
    tx: &mut dyn Tx,
    project: &ProjectId,
    name: &ProjectName,
) -> Result<(), RpcError> {
    scope::lock_project(tx, project)?;
    let Some(mark) = mark::of(tx, &Target::Project(project.clone()))?
        .filter(|mark| mark.state != State::Cancelled)
    else {
        return Ok(());
    };
    Err(error::conflict(
        format!("{name} {}", whereabouts(&mark)),
        FollowUp::ShowProject {
            project: name.clone(),
        }
        .details(),
    ))
}

/// Where `environment`'s removal stands, as `env ls` shows it: its latest
/// Deployment when that removes it, else a live mark waiting for the sweep.
/// A removal that applied with no live mark left was restored from Trash, so
/// nothing is shown.
pub(crate) fn listed(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Option<EnvironmentRemoval>, RpcError> {
    let mark = mark::naming(tx, environment)?;
    if let Some(removal) = deployment::latest_removal(tx, environment)?
        .filter(|removal| mark.is_some() || removal.status != DeploymentStatus::Applied)
    {
        return Ok(Some(EnvironmentRemoval::Deployment(Box::new(removal))));
    }
    Ok(mark.map(|mark| EnvironmentRemoval::Pending {
        because: match mark.accepted.get(environment) {
            Some(Accepted::Everything { because }) => match because {
                Closed::PullRequest => RemovedBecause::PullRequest,
                Closed::Idle => RemovedBecause::Idle,
                Closed::Synced => RemovedBecause::Synced,
                Closed::Moved => RemovedBecause::Moved,
                Closed::Person => RemovedBecause::Removed,
            },
            _ => RemovedBecause::Removed,
        },
        since: mark.at,
    }))
}

/// Refuse to take the Default Environment off the Servers while any other Environment
/// of its Project may still run there. So the Default comes off last.
pub(crate) fn guard_removal(tx: &mut dyn Tx, environment: &Environment) -> Result<(), RpcError> {
    let summary = &environment.summary;
    let project = scope::project_of(tx, &summary.id)?;
    if summary.id != project.default_environment {
        return Ok(());
    }
    let members = scope::members(tx, &project.id)?;
    let others = members.iter().filter(|member| member.id != summary.id);
    let running = still_running(tx, others)?;
    if let Some(first) = running.first() {
        return Err(error::conflict(
            format!(
                "{} is the Default Environment: it comes off last, after {}",
                summary.name,
                names(&running)
            ),
            show(&summary.project, first).within(json!({ "environments": running })),
        ));
    }
    Ok(())
}

fn names(names: &[EnvironmentName]) -> String {
    names
        .iter()
        .map(EnvironmentName::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

fn still_running<'a>(
    tx: &mut dyn Tx,
    members: impl Iterator<Item = &'a scope::Member>,
) -> Result<Vec<EnvironmentName>, RpcError> {
    let mut running = Vec::new();
    for member in members {
        if deployment::on_servers(tx, &member.id)?.is_some() {
            running.push(member.name.clone());
        }
    }
    Ok(running)
}

/// Refuse to remove the Default Environment on its own: it goes with its Project.
pub(crate) fn guard(tx: &mut dyn Tx, environment: &Environment) -> Result<(), RpcError> {
    let summary = &environment.summary;
    let default = tx.query(
        "SELECT name FROM config_project WHERE default_environment_id = ?1",
        &[summary.id.as_str().into()],
    )?;
    if !default.is_empty() {
        return Err(error::unsupported(
            format!(
                "{} is the Default Environment: it goes only with Project {}",
                summary.name, summary.project
            ),
            show(&summary.project, &summary.name).details(),
        ));
    }
    Ok(())
}

/// The order a Project's Environments come off the Servers: the Default after every
/// other.
pub(crate) fn teardown_order<'a>(
    members: &'a [scope::Member],
    default: &EnvironmentId,
) -> Vec<&'a scope::Member> {
    let mut order: Vec<&scope::Member> = members.iter().collect();
    order.sort_by_key(|member| &member.id == default);
    order
}
