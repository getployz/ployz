//! Reading what ran: Head, Applied State, in-flight and past Deployments.

use super::*;
use crate::service::query::{Rollout, RolloutEffect, RolloutStage};

/// `environment`'s latest `limit` Deployments that were admitted and weren't
/// superseded, newest first: none waiting for CI.
pub(crate) fn history(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    limit: i64,
) -> Result<Vec<DeploymentSummary>, RpcError> {
    let columns = columns(tx);
    tx.query(
        &format!(
            "SELECT {columns} FROM config_deployment \
             WHERE environment_id = ?1 AND {NUMBERED} AND {not_superseded} \
             ORDER BY number DESC LIMIT ?2",
            not_superseded = NOT_SUPERSEDED.as_str()
        ),
        &[environment.as_str().into(), limit.into()],
    )?
    .iter()
    .map(|row| stored(tx, row).map(|stored| stored.summary))
    .collect()
}

pub(crate) fn removed_volumes(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<BTreeMap<String, BTreeSet<MachineId>>, RpcError> {
    let mut removed: BTreeMap<String, BTreeSet<MachineId>> = BTreeMap::new();
    for row in tx.query(
        &format!(
            "SELECT nodes FROM config_deployment WHERE environment_id = ?1 AND saved_revision = {} \
             ORDER BY number",
            NOTHING.0
        ),
        &[environment.as_str().into()],
    )? {
        let nodes: Vec<TargetNode> = row.json(0, "Deployment")?;
        for node in nodes {
            if let TargetNode::Volume { id, deletes, .. } = node {
                removed.insert(
                    id.as_str().to_owned(),
                    deletes
                        .into_iter()
                        .flatten()
                        .map(|copy| copy.machine_id)
                        .collect(),
                );
            }
        }
    }
    Ok(removed)
}

/// Applied State: each node as its latest confirmed Deployment applied it, as one
/// document shaped like `like`.
pub(crate) fn applied_state(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    like: &SavedEnvironmentIntent,
) -> Result<SavedEnvironmentIntent, RpcError> {
    let rows = applied::rows(tx, environment)?;
    scope::nodes(&rows, like, "Applied State")
}

/// The resource ID of each Volume Applied State holds: a Deploy put its data on a Server.
pub(crate) fn deployed_volumes(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    like: &SavedEnvironmentIntent,
) -> Result<BTreeSet<String>, RpcError> {
    Ok(applied_state(tx, environment, like)?
        .volumes
        .into_iter()
        .map(|volume| volume.resource_id)
        .collect())
}

/// What reviews compare Working State against: Applied State, overlaid with the
/// target nodes of the newest Deployment in flight, if any. Its token changes
/// whenever a Deployment is admitted or ends.
pub(crate) fn head(tx: &mut dyn Tx, environment: &Environment) -> Result<Head, RpcError> {
    let id = &environment.summary.id;
    let regions = applied::regions(tx, id)?;
    let mut applied = applied_state(tx, id, &environment.working)?;
    applied.region = applied::region(tx, id)?;
    let in_flight = in_flight_sql();
    let ended = tx
        .query(
            &format!(
                "SELECT COUNT(*) FROM config_deployment \
                 WHERE environment_id = ?1 AND {NUMBERED} AND {not_superseded} \
                 AND NOT {in_flight}",
                not_superseded = NOT_SUPERSEDED.as_str()
            ),
            &[id.as_str().into()],
        )?
        .first()
        .ok_or_else(|| error::corrupt("Deployment count"))?
        .int(0)?;
    let rows = tx.query(
        &format!(
            "SELECT number, saved_revision, nodes, cluster_domain FROM config_deployment \
             WHERE environment_id = ?1 AND {NUMBERED} AND {in_flight} ORDER BY number DESC"
        ),
        &[id.as_str().into()],
    )?;
    let mut head = Head {
        token: format!("0.{ended}"),
        intent: applied.clone(),
        applied,
        regions,
        in_flight: Vec::new(),
        may_run: may_run(tx, id)?,
    };
    for row in &rows {
        let saved = saved_at(tx, id, row.number(1, "revision")?)?;
        let nodes: Vec<TargetNode> = row.json(2, "Deployment")?;
        let mut target = InFlight {
            cluster_domain: row.parse_optional(3, "Cluster Domain")?,
            region: saved.region.clone(),
            services: nodes
                .iter()
                .filter_map(|node| match node {
                    TargetNode::Service { .. } | TargetNode::Retire { .. } => saved
                        .services
                        .iter()
                        .find(|service| service.id == node.id()),
                    TargetNode::Volume { .. } | TargetNode::Config { .. } => None,
                })
                .cloned()
                .collect(),
            // A Volume the Deployment removes isn't in Head.
            volumes: nodes
                .iter()
                .filter_map(|node| match node {
                    TargetNode::Volume { deletes: None, .. } => saved
                        .volumes
                        .iter()
                        .find(|volume| volume.resource_id == node.id()),
                    TargetNode::Service { .. }
                    | TargetNode::Retire { .. }
                    | TargetNode::Config { .. }
                    | TargetNode::Volume {
                        deletes: Some(_), ..
                    } => None,
                })
                .cloned()
                .collect(),
            configs: nodes
                .iter()
                .filter_map(|node| match node {
                    TargetNode::Config { .. } => saved
                        .configs
                        .iter()
                        .find(|config| config.resource_id == node.id()),
                    TargetNode::Service { .. }
                    | TargetNode::Retire { .. }
                    | TargetNode::Volume { .. } => None,
                })
                .cloned()
                .collect(),
            removes: BTreeSet::new(),
        };
        crate::volume::size::held(tx, id, &mut target.volumes)?;
        target.removes = nodes
            .iter()
            .map(TargetNode::id)
            .filter(|id| {
                !target.services.iter().any(|service| service.id == *id)
                    && !target
                        .volumes
                        .iter()
                        .any(|volume| volume.resource_id == *id)
                    && !target
                        .configs
                        .iter()
                        .any(|config| config.resource_id == *id)
            })
            .map(str::to_owned)
            .collect();
        if head.in_flight.is_empty() {
            head.token = format!("{}.{ended}", row.int(0)?);
            let intent = &mut head.intent;
            intent
                .services
                .retain(|service| nodes.iter().all(|node| node.id() != service.id));
            intent
                .volumes
                .retain(|volume| nodes.iter().all(|node| node.id() != volume.resource_id));
            intent
                .configs
                .retain(|config| nodes.iter().all(|node| node.id() != config.resource_id));
            intent.configs.extend(target.configs.iter().cloned());
            intent.services.extend(target.services.iter().cloned());
            intent.volumes.extend(target.volumes.iter().cloned());
            if !target.services.is_empty() {
                intent.region.clone_from(&target.region);
            }
        }
        head.in_flight.push(target);
    }
    Ok(head)
}

/// What `environment`'s Deployments in flight do to each Service they target, by
/// Service ID, judged from the nodes each was admitted with against `head`'s Applied
/// State, never from its runner's plan. A running Deployment speaks for a Service
/// before a queued one, and an earlier before a later; one that leaves a Service as
/// Applied State holds it says nothing of it.
pub(crate) fn rollouts(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    head: &Head,
) -> Result<BTreeMap<String, Rollout>, RpcError> {
    let mut deployments = load_where(
        tx,
        &format!("environment_id = ?1 AND {NUMBERED} AND {}", in_flight_sql()),
        &[environment.as_str().into()],
    )?;
    deployments.sort_by_key(|stored| (!stored.summary.status.claimed(), stored.summary.number));
    let landing = Landing::deployed(head);
    let mut rollouts = BTreeMap::new();
    for stored in &deployments {
        let saved = saved_at(tx, environment, stored.summary.saved)?;
        let builds = build::views(tx, stored)?;
        let (stage, started_at) = if stored.summary.status.claimed() {
            (RolloutStage::Running, stored.summary.started_at)
        } else {
            (RolloutStage::Queued, None)
        };
        for node in &stored.nodes {
            let effect = match node {
                TargetNode::Retire { .. } => Some(RolloutEffect::Stops),
                TargetNode::Service { name, .. } => saved
                    .services
                    .iter()
                    .find(|service| service.id == node.id())
                    .and_then(|service| {
                        let build = builds.iter().find(|build| build.service == *name);
                        let uploaded = matches!(service.config.source, ServiceSource::Empty { .. })
                            && uploads::own(stored, &service.id).is_some();
                        effect(&saved, &landing, service, (build, uploaded))
                    }),
                TargetNode::Volume { .. } | TargetNode::Config { .. } => None,
            };
            if let Some(effect) = effect {
                rollouts.entry(node.id().to_owned()).or_insert(Rollout {
                    stage,
                    effect,
                    started_at,
                });
            }
        }
    }
    Ok(rollouts)
}

/// What a Deployment of `saved` does to its `service` over `landing`, Applied State
/// alone, given its build in it, if any, and whether it builds from an upload. One
/// Applied State lacks starts; one it holds otherwise restarts. One it holds as
/// `saved` does restarts only on a new image: a Git Service's or an upload's build
/// decides, and until it reports the Deployment is deciding.
fn effect(
    saved: &SavedEnvironmentIntent,
    landing: &Landing<'_>,
    service: &SavedServiceIntent,
    (build, uploaded): (Option<&BuildView>, bool),
) -> Option<RolloutEffect> {
    if landing.services().all(|applied| applied.id != service.id) {
        return Some(RolloutEffect::Starts);
    }
    if changed(saved, landing, service) {
        return Some(RolloutEffect::Restarts);
    }
    match build.map(|build| build.status) {
        Some(build::BuildStatus::Built) => Some(RolloutEffect::Restarts),
        Some(build::BuildStatus::Reused | build::BuildStatus::Failed) => None,
        Some(
            build::BuildStatus::Pending
            | build::BuildStatus::Building
            | build::BuildStatus::Unrecognized,
        ) => Some(RolloutEffect::Deciding),
        None => (uploaded || matches!(service.config.source, ServiceSource::Git { .. }))
            .then_some(RolloutEffect::Deciding),
    }
}

/// The Services `environment`'s Deployments that started may have left running
/// without Applied State holding them: every Service of one of unknown outcome,
/// whose runner lost track of it, and each Service of one that failed or was
/// cancelled whose work started and didn't finish, or whose outcome its runner was
/// lost before recording. The runner names only the first failure it saw, so a
/// Service it reports as never attempted may still have a row that started: a
/// Container it created beside the one it names. A Service stays in doubt until a
/// later Deployment of every Service applies and reaches it: one of some Services
/// leaves the rest in doubt, and so does one that left the Service waiting, since
/// it changed nothing of it. A Service comes once for each such Deployment, as
/// each may have put its own routes and mounts in place.
fn may_run(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Vec<SavedServiceIntent>, RpcError> {
    let mut services = Vec::new();
    let mut doubt = Doubt::Every;
    let mut before = i64::MAX;
    loop {
        let settler = tx.query(
            &format!(
                "SELECT number, run FROM config_deployment \
                 WHERE environment_id = ?1 AND status = '{APPLIED}' AND {full} \
                 AND number < ?2 ORDER BY number DESC LIMIT 1",
                full = scope_sql::FULL
            ),
            &[environment.as_str().into(), before.into()],
        )?;
        let settler = settler
            .first()
            .map(|row| Ok::<_, RpcError>((row.int(0)?, row.json::<Run>(1, "Deployment run")?)))
            .transpose()?;
        let after = settler.as_ref().map_or(0, |(number, _)| *number);
        in_doubt(tx, environment, (after, before), &doubt, &mut services)?;
        let Some((_, run)) = settler else {
            break;
        };
        let waiting: BTreeSet<String> = run
            .unreached()
            .filter(|id| doubt.holds(id))
            .cloned()
            .collect();
        if waiting.is_empty() {
            break;
        }
        doubt = Doubt::Only(waiting);
        before = after;
    }
    Ok(services)
}

/// Which Services [`may_run`] still holds in doubt: every one, or only those
/// each full Deployment that applied, read so far, left waiting.
enum Doubt {
    Every,
    Only(BTreeSet<String>),
}

impl Doubt {
    fn holds(&self, service: &str) -> bool {
        match self {
            Self::Every => true,
            Self::Only(services) => services.contains(service),
        }
    }
}

/// Add to `services` each Service in `doubt` that `environment`'s Deployments
/// numbered after `after` and before `before` may have left running, by
/// [`may_run`].
fn in_doubt(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    (after, before): (i64, i64),
    doubt: &Doubt,
    services: &mut Vec<SavedServiceIntent>,
) -> Result<(), RpcError> {
    let rows = tx.query(
        &format!(
            "SELECT saved_revision, nodes, status, run, id FROM config_deployment \
             WHERE environment_id = ?1 AND {NUMBERED} AND started IS NOT NULL \
             AND (status IN ('{UNKNOWN}', '{FAILED}', '{CANCELLED}') OR {lapsed}) \
             AND number > ?2 AND number < ?3",
            lapsed = lapsed_sql(),
        ),
        &[environment.as_str().into(), after.into(), before.into()],
    )?;
    for row in &rows {
        let saved = saved_at(tx, environment, row.number(0, "revision")?)?;
        let nodes: Vec<TargetNode> = row.json(1, "Deployment")?;
        let ended = matches!(
            row.variant::<DeploymentStatus>(2, "Deployment status")?,
            DeploymentStatus::Failed | DeploymentStatus::Cancelled
        );
        let run: Run = row.json(3, "Deployment run")?;
        let started = if ended {
            started_runtimes(tx, row.text(4)?)?
        } else {
            BTreeSet::new()
        };
        for node in &nodes {
            if node.service().is_none() || !doubt.holds(node.id()) {
                continue;
            }
            let doubtful = match run.nodes.get(node.id()) {
                Some(NodeStatus::Failed | NodeStatus::Unknown | NodeStatus::Unrecognized) => true,
                Some(NodeStatus::Deployed | NodeStatus::Removed | NodeStatus::Unchanged) => false,
                Some(NodeStatus::Pending | NodeStatus::NotAttempted) | None => node
                    .runtimes()
                    .into_iter()
                    .any(|runtime| started.contains(runtime)),
            };
            if ended && !doubtful {
                continue;
            }
            if let Some(service) = saved
                .services
                .iter()
                .find(|service| service.id == node.id())
            {
                services.push(service.clone());
            }
        }
    }
    Ok(())
}

/// The runtime Services Deployment `id`'s runner began work on, on any Server. A
/// row keeps when it started however its state is rewritten later, including by
/// the settling of unfinished rows as never attempted when the Deployment ends.
fn started_runtimes(tx: &mut dyn Tx, id: &str) -> Result<BTreeSet<ServiceName>, RpcError> {
    tx.query(
        "SELECT DISTINCT service FROM config_deployment_row \
         WHERE deployment_id = ?1 AND started IS NOT NULL",
        &[id.into()],
    )?
    .iter()
    .map(|row| row.parse(0, "Deployment row"))
    .collect()
}

/// The Cluster Domain each generated domain runs under, by node ID and prefix: that
/// of the Deployment that applied it, else of the newest Deployment in flight that
/// puts it in place.
pub(crate) fn cluster_domains(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    head: &Head,
) -> Result<BTreeMap<(String, String), Hostname>, RpcError> {
    let mut applied = BTreeMap::new();
    for row in &tx.query(
        "SELECT a.node_id, d.cluster_domain FROM config_applied a \
         JOIN config_deployment d ON d.id = a.deployment_id \
         WHERE a.environment_id = ?1 AND d.cluster_domain IS NOT NULL",
        &[environment.as_str().into()],
    )? {
        applied.insert(row.text(0)?.to_owned(), row.parse(1, "Cluster Domain")?);
    }
    let mut domains = BTreeMap::new();
    let running = head
        .applied
        .services
        .iter()
        .filter_map(|service| Some((service, applied.get(&service.id)?)));
    let in_flight = head.in_flight.iter().flat_map(|target| {
        let cluster = target.cluster_domain.as_ref();
        target
            .services
            .iter()
            .filter_map(move |service| Some((service, cluster?)))
    });
    for (service, cluster) in running.chain(in_flight) {
        for managed in &service.config.managed_hostnames {
            domains
                .entry((service.id.clone(), managed.prefix.clone()))
                .or_insert_with(|| cluster.clone());
        }
    }
    Ok(domains)
}

/// `environment`'s Deployment that may still run, if any: queued, or claimed by a
/// runner whose lease holds.
pub(crate) fn in_flight(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Option<DeploymentSummary>, RpcError> {
    latest_where(tx, environment, &in_flight_sql())
}

/// `environment`'s latest Deployment queued or claimed, even one whose runner's lease
/// lapsed: what it sent the Machines may still land.
pub(crate) fn claimed_or_queued(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Option<DeploymentSummary>, RpcError> {
    latest_where(tx, environment, IN_FLIGHT.as_str())
}

/// How long after a Deployment that ran ends its Servers may still be doing what it
/// sent: a Machine finishes admitted work its caller stopped waiting for, and a
/// runner waits two minutes on each call.
pub(crate) const SETTLING: i64 = 10 * 60;

/// `environment`'s latest Deployment that ran, whatever its outcome, and whose
/// Servers may still be doing what it sent at `looked`, or at now if that is
/// earlier: it started (a runner claimed it), and it ended, or its runner may have
/// acted, no earlier than [`SETTLING`] before then. Which column says so:
/// - `ended`, for every row: the end its last edge stamped (record.rs `end`,
///   `cancel_in_flight`).
/// - Its runner lease, which every record renews (record.rs `record`), for one
///   whose runner may act until it: the row says `running` or `cancelling` while
///   it holds and once it lapsed unwritten, and `unknown` once lost. Losing its
///   runner stamps `ended` no later than the lease ([`super::runner_lost`]), so the
///   lease bounds such a run. An Unknown run whose runner later records an
///   Interrupted outcome is bounded by the later of the two.
/// - Its runner lease too, whatever its status, for one with no `ended`: only a
///   row in a shape no Store writes ([`super::Raw`]) can be one of any other
///   status, and every Store before [`super::Standing`] counted its lease.
///
/// So a typed applied, failed or cancelled run is bounded by `ended` alone: a
/// runner's record renews the lease just before the end it records, so the lease
/// would hold such a run [`super::LEASE`] longer.
pub(crate) fn settling(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    looked: i64,
) -> Result<Option<DeploymentSummary>, RpcError> {
    let since = looked.min(now()) - SETTLING;
    latest_where(
        tx,
        environment,
        &format!(
            "started IS NOT NULL AND (ended >= {since} \
             OR ((ended IS NULL OR status IN ('{RUNNING}', '{CANCELLING}', '{UNKNOWN}')) \
             AND lease >= {since}))"
        ),
    )
}

/// `environment`'s latest Deployment that started (claimed by a runner), or a
/// removal that applied without one. What may run on the Servers.
pub(crate) fn last_ran(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Option<DeploymentSummary>, RpcError> {
    latest_where(
        tx,
        environment,
        &format!(
            "(started IS NOT NULL OR (status = '{APPLIED}' AND saved_revision = {}))",
            NOTHING.0
        ),
    )
}

/// The Deployment through which `environment` may still run on the Servers: one
/// in flight, or the last that ran unless it was a removal that applied. None
/// when nothing ever ran or its removal applied.
pub(crate) fn on_servers(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Option<DeploymentSummary>, RpcError> {
    match in_flight(tx, environment)? {
        Some(running) => Ok(Some(running)),
        None => ran(tx, environment),
    }
}

/// The last Deployment that ran `environment` on the Servers, unless it was a
/// removal that applied. None when nothing of it ever ran, or its removal applied.
pub(crate) fn ran(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Option<DeploymentSummary>, RpcError> {
    Ok(last_ran(tx, environment)?
        .filter(|ran| !(ran.remove && ran.status == DeploymentStatus::Applied)))
}

/// `environment`'s latest Deployment, when that removes it.
pub(crate) fn latest_removal(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Option<DeploymentSummary>, RpcError> {
    Ok(history(tx, environment, 1)?
        .into_iter()
        .next()
        .filter(|latest| latest.remove))
}

/// The Saved revision with the most recent recorded switch. A removal can be
/// the last switch, in which case there is no Live revision. After the latest
/// numbered Deployment with a timestamp, fall back to the previous Applied rule
/// for outcomes written before switch tracking and shutdowns without a runner.
pub(crate) fn live(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Option<Revision>, RpcError> {
    #[derive(Deserialize)]
    struct Switch {
        live_at: Option<i64>,
    }

    let mut latest = None;
    let mut newest_stamped = 0;
    for row in tx.query(
        &format!(
            "SELECT saved_revision, run, number FROM config_deployment
             WHERE environment_id = ?1 AND {NUMBERED} AND run LIKE '%\"live_at\"%'
             ORDER BY number DESC"
        ),
        &[environment.as_str().into()],
    )? {
        let switch: Switch = row.json(1, "Deployment switch")?;
        if let Some(at) = switch.live_at {
            newest_stamped = newest_stamped.max(row.int(2)?);
            if latest.is_some_and(|(newest, _)| at <= newest) {
                continue;
            }
            let saved =
                Revision(u64::try_from(row.int(0)?).map_err(|_| error::corrupt("Saved revision"))?);
            latest = Some((at, saved));
        }
    }
    let mut condition = format!("status = '{APPLIED}' AND number > {newest_stamped}");
    while let Some(stored) = latest_stored_where(tx, environment, &condition)? {
        let deployment = stored.summary;
        if !stored.run.tracks_live && !deployment.all_waiting {
            return Ok(Some(deployment.saved).filter(|saved| *saved != NOTHING));
        }
        condition = format!(
            "status = '{APPLIED}' AND number > {newest_stamped} AND number < {}",
            deployment.numbered()?
        );
    }

    Ok(latest
        .map(|(_, saved)| saved)
        .filter(|saved| *saved != NOTHING))
}

/// Whether the latest Deployment of Saved `revision` failed. Any later attempt
/// at it clears it, even one superseded before it ran.
pub(crate) fn failed(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    revision: Revision,
) -> Result<bool, RpcError> {
    let condition = format!("saved_revision = {}", revision_param(revision)?);
    Ok(latest_where(tx, environment, &condition)?
        .is_some_and(|deployment| deployment.status == DeploymentStatus::Failed))
}

/// Whether Saved `revision` was only ever shipped by Deployments that ended having
/// run nothing, and at least one shipped it: the save is all that is left of them. A
/// run that settled any node into Applied State before it stopped ran something. A
/// Superseded one was never claimed. It only labels a review, so an unreadable run
/// reads as "not known to have run nothing" rather than failing the review.
pub(crate) fn only_ran_nothing(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    revision: Revision,
) -> Result<bool, RpcError> {
    let rows = tx.query(
        &format!(
            "SELECT status, run FROM config_deployment \
             WHERE environment_id = ?1 AND {NUMBERED} AND saved_revision = ?2 \
             AND {not_superseded}",
            not_superseded = NOT_SUPERSEDED.as_str()
        ),
        &[
            environment.as_str().into(),
            revision_param(revision)?.into(),
        ],
    )?;
    if rows.is_empty() {
        return Ok(false);
    }
    for row in &rows {
        if row.variant::<DeploymentStatus>(0, "Deployment status")? != DeploymentStatus::Failed {
            return Ok(false);
        }
        let Ok(run) = row.json::<Run>(1, "Deployment run") else {
            return Ok(false);
        };
        if !matches!(run.outcome, Some(Outcome::NotExecuted { .. }))
            || run.nodes.values().any(|status| status.applied(false))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `environment`'s latest numbered Deployment matching `condition`.
pub(super) fn latest_where(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    condition: &str,
) -> Result<Option<DeploymentSummary>, RpcError> {
    Ok(latest_stored_where(tx, environment, condition)?.map(|stored| stored.summary))
}

fn latest_stored_where(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    condition: &str,
) -> Result<Option<Stored>, RpcError> {
    let columns = columns(tx);
    tx.query(
        &format!(
            "SELECT {columns} FROM config_deployment \
             WHERE environment_id = ?1 AND {NUMBERED} AND {condition} \
             ORDER BY number DESC LIMIT 1"
        ),
        &[environment.as_str().into()],
    )?
    .first()
    .map(|row| stored(tx, row))
    .transpose()
}

/// Every Deployment of `who`'s Organization waiting for CI of commit `head` of
/// `repository_id`, with its Environment and push, by Environment.
pub(crate) fn held_for_head(
    tx: &mut dyn Tx,
    who: &Actor,
    repository_id: RepositoryId,
    head: &CommitSha,
) -> Result<Vec<(DeploymentId, EnvironmentId, GitPush)>, RpcError> {
    tx.query(
        &format!(
            "SELECT id, environment_id, push_branch FROM config_deployment \
         WHERE organization_id = ?1 AND push_repository_id = ?2 AND push_head = ?3 \
         AND status = '{WAITING_FOR_CI}' ORDER BY environment_id, admitted, id"
        ),
        &[
            who.organization.as_str().into(),
            repository_id.into(),
            head.as_str().into(),
        ],
    )?
    .iter()
    .map(|row| {
        Ok((
            row.parse(0, "identity")?,
            row.parse(1, "identity")?,
            GitPush {
                repository_id,
                branch: row.parse(2, "Deployment push")?,
                head: head.clone(),
            },
        ))
    })
    .collect()
}

/// The Services a Deployment waiting for CI selected, by ID; none selects every one.
pub(crate) fn held_services(tx: &mut dyn Tx, id: &DeploymentId) -> Result<Vec<String>, RpcError> {
    tx.query(
        "SELECT push_services FROM config_deployment WHERE id = ?1",
        &[id.as_str().into()],
    )?
    .first()
    .map(|row| match row.optional_text(0)? {
        Some(_) => row.json(0, "Deployment"),
        None => Ok(Vec::new()),
    })
    .transpose()
    .map(Option::unwrap_or_default)
}

/// Every queued Deployment no runner claimed that was admitted before `before`
/// (Unix seconds), oldest first: those whose dispatch may have been lost.
pub(crate) fn unclaimed(tx: &mut dyn Tx, before: i64) -> Result<Vec<Unclaimed>, RpcError> {
    tx.query(
        &format!(
            "SELECT organization_id, environment_id, id, admitted FROM config_deployment \
         WHERE status = '{QUEUED}' AND runner IS NULL AND admitted < ?1 ORDER BY admitted, id"
        ),
        &[before.into()],
    )?
    .iter()
    .map(|row| {
        Ok(Unclaimed {
            organization: row.parse(0, "identity")?,
            environment: row.parse(1, "identity")?,
            deployment: row.parse(2, "identity")?,
            admitted_at: row.int(3)?,
        })
    })
    .collect()
}

/// One Deployment in `who`'s Organization, with its Node Outcomes.
pub(crate) fn view(
    tx: &mut dyn Tx,
    who: &Actor,
    id: &DeploymentId,
) -> Result<DeploymentView, RpcError> {
    let stored = owned(tx, who, id)?;
    let environment = scope::load_by_id(tx, &stored.summary.environment_id)?;
    let mut saved = None;
    let by_service = super::rows::by_service(tx, &stored)?;
    let mut rows = super::rows::of_nodes(tx, &stored, &by_service, &mut saved)?;
    let mut targets: Vec<&TargetNode> = stored.nodes.iter().collect();
    targets.sort_by(|a, b| a.listed().cmp(&b.listed()));
    // Only nodes sharing a kind and name need Saved State to order, which is rare.
    if targets
        .windows(2)
        .any(|pair| matches!(pair, [a, b] if a.listed() == b.listed()))
    {
        let saved = match saved.take() {
            Some(saved) => saved,
            None => saved_at(tx, &stored.summary.environment_id, stored.summary.saved)?,
        };
        targets.sort_by(|a, b| a.order(&saved).cmp(&b.order(&saved)));
    }
    let nodes: Vec<NodeOutcome> = targets
        .into_iter()
        .map(|node| NodeOutcome {
            node: node.shown(),
            rows: rows.remove(node.id()).unwrap_or_default(),
            cancelled: stored.run.nodes.get(node.id()) == Some(&NodeStatus::Failed)
                && stored.run.cancelled.contains(node.id()),
            outcome: match (stored.run.nodes.get(node.id()), stored.summary.status) {
                (Some(status), _) => *status,
                (None, DeploymentStatus::Unknown | DeploymentStatus::Unrecognized) => {
                    NodeStatus::Unknown
                }
                (
                    None,
                    DeploymentStatus::Queued
                    | DeploymentStatus::Running
                    | DeploymentStatus::Cancelling,
                ) => NodeStatus::Pending,
                (
                    None,
                    DeploymentStatus::WaitingForCi
                    | DeploymentStatus::Superseded
                    | DeploymentStatus::Applied
                    | DeploymentStatus::Failed
                    | DeploymentStatus::Cancelled,
                ) => NodeStatus::NotAttempted,
            },
        })
        .collect();
    let runtime_names = stored
        .nodes
        .iter()
        .filter_map(|node| match node {
            TargetNode::Service { name, runtime, .. }
            | TargetNode::Retire { name, runtime, .. } => Some((name.clone(), runtime.clone())),
            TargetNode::Volume { .. } | TargetNode::Config { .. } => None,
        })
        .collect();
    let builds = build::views(tx, &stored)?;
    let rolls_back = undone(tx, &stored.summary)?;
    let untargeted = super::rows::untargeted(&stored, &by_service);
    let mut steps = super::steps::of(tx, &stored.summary.id)?;
    for step in &mut steps {
        if let Some(runtime) = &step.service {
            step.service = Some(super::record::current_service(&stored.nodes, runtime).clone());
        }
    }
    Ok(DeploymentView {
        trace_id: stored.summary.id.trace_id(),
        steps,
        builds,
        runtime_names,
        rolls_back,
        untargeted,
        deployment: stored.summary,
        environment: environment.summary,
        namespace: stored.namespace,
        nodes,
        preview: stored.run.preview,
    })
}

/// One Git build of a Deployment in `who`'s Organization, with its log.
pub(crate) fn build_log(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &build::BuildLogQuery,
) -> Result<build::BuildLogView, RpcError> {
    let stored = owned(tx, who, &query.deployment)?;
    build::log(tx, &stored, &query.service)
}

/// Where a page ended: the list position of its last row. A position is taken once,
/// at insert, and never moves, so the next page starts below it whatever became of
/// the row since: superseded, it leaves the list; promoted, it keeps its place, and
/// the page that showed it as a hold stays the only one that shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cursor(i64);

impl Cursor {
    /// An opaque word for the API: the position, base64 without padding.
    pub(crate) fn encode(&self) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(self.0.to_string())
    }

    /// The position an [`encode`](Self::encode)d word carries; none for any other text.
    pub(crate) fn decode(word: &str) -> Option<Self> {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(word)
            .ok()?;
        let text = String::from_utf8(bytes).ok()?;
        let listed: i64 = text.parse().ok()?;
        (listed > 0 && listed.to_string() == text).then_some(Self(listed))
    }
}

/// One page of `environment`'s [`LISTED`] Deployments, newest position first, after
/// the position `after` carries: where the previous page ended. The second element
/// says where this page ended when another follows.
pub(crate) fn page(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    limit: usize,
    after: Option<&Cursor>,
    ships: Option<&ServiceName>,
) -> Result<(Vec<DeploymentSummary>, Option<Cursor>), RpcError> {
    let columns = columns(tx);
    let batch = match ships {
        Some(_) => (limit + 1).max(100),
        None => limit + 1,
    };
    let mut page = Vec::new();
    let mut after = after.cloned();
    loop {
        let mut params: Vec<crate::storage::Param<'_>> = vec![
            environment.as_str().into(),
            i64::try_from(batch).unwrap_or(i64::MAX).into(),
        ];
        let mut after_sql = "";
        if let Some(after) = &after {
            params.push(after.0.into());
            after_sql = " AND listed < ?3";
        }
        let rows = tx.query(
            &format!(
                "SELECT {columns} FROM config_deployment \
                 WHERE environment_id = ?1 AND {listed}{after_sql} \
                 ORDER BY listed DESC LIMIT ?2",
                listed = LISTED.as_str()
            ),
            &params,
        )?;
        let fetched = rows.len();
        for row in &rows {
            let stored = stored(tx, row)?;
            after = Some(Cursor(stored.listed));
            if ships.is_none_or(|service| stored.summary.ships_service(service)) {
                page.push((stored.summary, Cursor(stored.listed)));
            }
        }
        if page.len() > limit || fetched < batch {
            break;
        }
    }
    let next = (page.len() > limit).then(|| {
        page.truncate(limit);
        page.last().map(|(_, cursor)| cursor.clone())
    });
    let page = page.into_iter().map(|(summary, _)| summary).collect();
    Ok((page, next.flatten()))
}

/// `environment`'s newest numbered Deployment, whatever page of its list it falls
/// on: holds take no number, so a burst of them never hides it.
pub(crate) fn latest_numbered(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Option<DeploymentSummary>, RpcError> {
    let columns = columns(tx);
    let rows = tx.query(
        &format!(
            "SELECT {columns} FROM config_deployment \
             WHERE environment_id = ?1 AND number IS NOT NULL ORDER BY number DESC LIMIT 1"
        ),
        &[environment.as_str().into()],
    )?;
    rows.first()
        .map(|row| stored(tx, row).map(|stored| stored.summary))
        .transpose()
}

/// Every Deployment of `environment` in flight, newest number first: queued, or
/// claimed by a runner whose lease holds. A bounded set, however long the list.
pub(crate) fn all_in_flight(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Vec<DeploymentSummary>, RpcError> {
    let columns = columns(tx);
    let in_flight = in_flight_sql();
    let rows = tx.query(
        &format!(
            "SELECT {columns} FROM config_deployment \
             WHERE environment_id = ?1 AND {NUMBERED} AND {in_flight} ORDER BY number DESC"
        ),
        &[environment.as_str().into()],
    )?;
    rows.iter()
        .map(|row| stored(tx, row).map(|stored| stored.summary))
        .collect()
}

/// The Servers Deployment `id` failed on, by name, sorted.
pub(crate) fn failed_on(tx: &mut dyn Tx, id: &DeploymentId) -> Result<Vec<String>, RpcError> {
    let stored = load(tx, id)?;
    let by_service = super::rows::by_service(tx, &stored)?;
    let mut servers: Vec<String> = super::rows::of_nodes(tx, &stored, &by_service, &mut None)?
        .into_values()
        .flatten()
        .filter(|row| {
            matches!(
                row.state,
                super::RowState::Failed {
                    stopped_by: crate::StoppedBy::Nothing,
                    ..
                }
            )
        })
        .map(|row| row.server)
        .collect();
    servers.sort();
    servers.dedup();
    Ok(servers)
}

/// The Machines Deployment `id` failed on because they didn't answer.
pub(crate) fn unanswered_on(
    tx: &mut dyn Tx,
    id: &DeploymentId,
) -> Result<BTreeSet<ployz_core::MachineId>, RpcError> {
    let stored = load(tx, id)?;
    let by_service = super::rows::by_service(tx, &stored)?;
    Ok(super::rows::of_nodes(tx, &stored, &by_service, &mut None)?
        .into_values()
        .flatten()
        .filter(|row| {
            matches!(
                row.state,
                super::RowState::Failed {
                    unanswered: true,
                    ..
                }
            )
        })
        .map(|row| row.machine_id)
        .collect())
}
