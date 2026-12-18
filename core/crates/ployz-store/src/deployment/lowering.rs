//! Freezing what a Deployment ships and lowering it to a Deploy Intent.

use super::*;

/// Which nodes a Deployment ships, besides the teardown of the Services `retire`
/// names. A full one ships every Service, Volume and Config, including the removal
/// of those Applied State holds and Saved does not, which deletes the Docker Volumes
/// `losses` names; `retire` comes from [`dropped`]: each Service Saved dropped, and
/// beside each it ships, the runtime Services that one no longer runs as. A named
/// one ships its Services and the Volumes and Configs they mount, and removes a
/// Volume of `losses` once it ships every Service that may run mounting it, at once
/// when none does.
pub(crate) struct Scope<'a> {
    pub(crate) targeting: Targeting<Narrow<'a>>,
    pub(crate) retire: &'a [Retire],
    pub(crate) losses: &'a [VolumeLoss],
}

/// The Services a named Deployment ships. With `every_saved`, it ships every Saved
/// change too: each Service, Volume and Config its [`Landing`] doesn't hold settled,
/// and the removal of each Config Saved drops.
pub(crate) struct Narrow<'a> {
    pub(crate) services: &'a [ServiceName],
    pub(crate) every_saved: bool,
}

impl<'a> Scope<'a> {
    /// `services`, or every node with `losses` when it names none. For a plan: it
    /// tears down nothing beyond what Saved dropped.
    pub(crate) fn of(services: &'a [ServiceName], losses: &'a [VolumeLoss]) -> Self {
        if services.is_empty() {
            Self {
                targeting: Targeting::Full { prune: false },
                retire: &[],
                losses,
            }
        } else {
            Self {
                targeting: Targeting::Named(Narrow {
                    services,
                    every_saved: false,
                }),
                retire: &[],
                losses: &[],
            }
        }
    }
}

/// A Service whose runtime Services a Deployment tears down: one Saved no longer
/// holds, by every runtime it may still run as; or, on a full Deployment, one
/// Saved still holds, by those it ran as and no longer does.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Retire {
    pub(crate) id: ServiceLineageId,
    pub(crate) name: ServiceName,
    pub(crate) runtimes: ServiceRemovals,
}

/// What tearing down the Services `removed` takes once Saved revision `saved`
/// dropped them: each by the runtime Services it may run as, by [`ran_as`]. One
/// still in `saved`, or that never ran nor will, has nothing to tear down, and a
/// runtime Service another kept Service runs is never one.
pub(crate) fn retirements(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    saved: &SavedEnvironmentIntent,
    removed: &BTreeSet<ServiceLineageId>,
) -> Result<Vec<Retire>, RpcError> {
    if removed.is_empty() {
        return Ok(Vec::new());
    }
    let history = Ran::history(tx, environment)?;
    retired(tx, environment, saved, removed, &history)
}

/// [`retirements`], weighed against `history`, the Environment's [`Ran::history`].
fn retired(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    saved: &SavedEnvironmentIntent,
    removed: &BTreeSet<ServiceLineageId>,
    history: &[Ran],
) -> Result<Vec<Retire>, RpcError> {
    let applied = applied_state(tx, environment, saved)?;
    let gone = |id: &str| removed.iter().any(|removed| removed.as_str() == id);
    let kept: BTreeSet<&ServiceName> = saved
        .services
        .iter()
        .chain(applied.services.iter().filter(|service| !gone(&service.id)))
        .map(|service| &service.config.private_dns)
        .collect();
    let mut retire = Vec::new();
    for id in removed {
        if saved
            .services
            .iter()
            .any(|service| service.id == id.as_str())
        {
            continue;
        }
        let (name, runtimes) = ran_as(history, &applied, id)?;
        let runtimes = ServiceRemovals::from_names(
            runtimes.iter().filter(|name| !kept.contains(name)).cloned(),
        );
        if let (Some(name), false) = (name, runtimes.is_empty()) {
            retire.push(Retire {
                id: id.clone(),
                name,
                runtimes,
            });
        }
    }
    Ok(retire)
}

/// One started or queued Deployment of an Environment, as [`ran_as`] reads it.
struct Ran {
    text: String,
    nodes: Vec<TargetNode>,
    run: Run,
    applied: bool,
}

impl Ran {
    /// Every started or queued Deployment of `environment`, newest first. Read once
    /// per write: each row's Run is large, and a full Deployment asks after every
    /// Service it ships.
    fn history(tx: &mut dyn Tx, environment: &EnvironmentId) -> Result<Vec<Self>, RpcError> {
        let span = crate::trace::under_current(|| {
            tracing::info_span!(
                target: crate::trace::TARGET,
                "history",
                ployz.rows = tracing::field::Empty,
            )
        });
        let _entered = span.enter();
        let rows = tx.query(
            &format!(
                "SELECT nodes, run, status FROM config_deployment \
             WHERE environment_id = ?1 AND number IS NOT NULL \
             AND (started IS NOT NULL OR status = '{QUEUED}') \
             ORDER BY number DESC"
            ),
            &[environment.as_str().into()],
        )?;
        span.record("ployz.rows", rows.len());
        rows.iter()
            .map(|row| {
                Ok(Self {
                    text: row.text(0)?.to_owned(),
                    nodes: row.json(0, "Deployment")?,
                    run: row.json(1, "Deployment")?,
                    applied: row.text(2)? == "applied",
                })
            })
            .collect()
    }
}

/// The name of Service lineage `id` and every runtime Service it may run as: by
/// `applied`, and by each started or queued Deployment of `history` since the last
/// one that removed it, less each runtime an Applied Deployment that reached it
/// since tore down beside it.
fn ran_as(
    history: &[Ran],
    applied: &SavedEnvironmentIntent,
    id: &ServiceLineageId,
) -> Result<(Option<ServiceName>, ServiceRemovals), RpcError> {
    let mut name = None;
    let mut runtimes = ServiceRemovals::default();
    if let Some(service) = applied
        .services
        .iter()
        .find(|service| service.id == id.as_str())
    {
        name = Some(crate::scope::service_name(service)?);
        runtimes.extend([service.config.private_dns.clone()]);
    }
    let named = node_pattern(id.as_str());
    let named = named.trim_matches('%');
    let mut torn_down = BTreeSet::new();
    for ran in history.iter().filter(|ran| ran.text.contains(named)) {
        // What ran it before a Deployment removed it is gone.
        if ran.run.nodes.get(id.as_str()) == Some(&NodeStatus::Removed) {
            break;
        }
        // Applied means every operation the preview planned completed, so the
        // Deployment tore down what it shipped beside on every Machine it reached.
        // A copy on a Machine it could not check is the next full Deploy's prune,
        // not a removal to name again. What any other Deployment shipped or tried
        // to tear down may run still, and so may what an Applied one left waiting:
        // it planned nothing for that Service.
        let torn = ran.applied && ran.run.unreached().all(|left| left != id.as_str());
        for node in ran.nodes.iter().filter(|node| node.id() == id.as_str()) {
            if let TargetNode::Service {
                name: then,
                removals,
                ..
            }
            | TargetNode::Retire {
                name: then,
                runtimes: removals,
                ..
            } = node
            {
                name.get_or_insert_with(|| then.clone());
                if torn {
                    torn_down.extend(removals.iter().cloned());
                }
                runtimes.extend(
                    node.runtimes()
                        .into_iter()
                        .filter(|runtime| !torn_down.contains(*runtime))
                        .cloned(),
                );
            }
        }
    }
    Ok((name, runtimes))
}

/// What a full Deployment of `saved` tears down beside each Service it ships: the
/// runtime Services the Service ran as, by [`ran_as`], and no Service of `saved`
/// runs as now.
fn renamed(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    saved: &SavedEnvironmentIntent,
    history: &[Ran],
) -> Result<Vec<Retire>, RpcError> {
    let applied = applied_state(tx, environment, saved)?;
    let runs: BTreeSet<&ServiceName> = saved
        .services
        .iter()
        .map(|service| &service.config.private_dns)
        .collect();
    let mut retire = Vec::new();
    for service in &saved.services {
        let id = parse_stored(&service.id)?;
        let (_, runtimes) = ran_as(history, &applied, &id)?;
        let runtimes = ServiceRemovals::from_names(
            runtimes.iter().filter(|name| !runs.contains(name)).cloned(),
        );
        if !runtimes.is_empty() {
            retire.push(Retire {
                id,
                name: crate::scope::service_name(service)?,
                runtimes,
            });
        }
    }
    Ok(retire)
}

/// What a full Deployment of `saved` tears down: each Service `landing` may run
/// and `saved` dropped, and each a Deployment that started and ended short of
/// Applied put in place and `saved` lacks, by [`retirements`]; and beside each
/// Service it ships, the runtime Services that one no longer runs as, by
/// [`renamed`].
pub(crate) fn dropped(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    saved: &SavedEnvironmentIntent,
    landing: &Landing<'_>,
) -> Result<Vec<Retire>, RpcError> {
    let mut removed = landing
        .dropped(saved)
        .services
        .iter()
        .map(|service| parse_stored(&service.id))
        .collect::<Result<BTreeSet<ServiceLineageId>, _>>()?;
    let in_flight = in_flight_sql();
    let rows = tx.query(
        &format!(
            "SELECT nodes FROM config_deployment \
             WHERE environment_id = ?1 AND {NUMBERED} AND started IS NOT NULL \
             AND status != '{APPLIED}' AND NOT {in_flight}"
        ),
        &[environment.as_str().into()],
    )?;
    for row in &rows {
        let nodes: Vec<TargetNode> = row.json(0, "Deployment")?;
        for node in nodes {
            if let Some(ServiceNode { id, .. }) = node.service()
                && !saved
                    .services
                    .iter()
                    .any(|service| service.id == id.as_str())
            {
                removed.insert(id.clone());
            }
        }
    }
    let history = Ran::history(tx, environment)?;
    let mut retire = retired(tx, environment, saved, &removed, &history)?;
    retire.extend(renamed(tx, environment, saved, &history)?);
    Ok(retire)
}

/// What a Deployment lowers: the Saved Services it ships and the runtime
/// Services it tears down.
pub(crate) struct Ships {
    pub(crate) targeting: Targeting<Vec<ServiceName>>,
    pub(crate) removals: ServiceRemovals,
}

/// Whether `saved`'s `service` would run otherwise than `landing` leaves it: it,
/// or a Config or Volume it mounts, isn't settled there, or it runs outside
/// `saved`'s default region. A changed Config or Volume ships with the Service that
/// mounts it, and is recorded only once that Service is a node.
pub(crate) fn changed(
    saved: &SavedEnvironmentIntent,
    landing: &Landing<'_>,
    service: &SavedServiceIntent,
) -> bool {
    !landing.settled_service(service)
        || !landing.in_region(service, saved.region.as_ref())
        || service.config_attachments.iter().any(|mount| {
            let id = &mount.config_resource_id;
            match saved
                .configs
                .iter()
                .find(|config| config.resource_id == *id)
            {
                Some(config) => !landing.settled_config(config),
                None => landing.configs().any(|config| config.resource_id == *id),
            }
        })
        || service.volume_attachments.iter().any(|mount| {
            let id = &mount.volume_resource_id;
            match saved
                .volumes
                .iter()
                .find(|volume| volume.resource_id == *id)
            {
                Some(volume) => !landing.settled_volume(volume),
                None => landing.volumes().any(|volume| volume.resource_id == *id),
            }
        })
}

pub(crate) fn ship_shared_images(
    saved: &SavedEnvironmentIntent,
    named: &mut Vec<ServiceName>,
) -> Result<(), RpcError> {
    let mut at = 0;
    while let Some(name) = named.get(at).cloned() {
        at += 1;
        let Some(shipped) = saved
            .services
            .iter()
            .find(|service| service.slug == name.as_str())
        else {
            continue;
        };
        let sharing = saved.services.iter().filter(|other| {
            shipped.config.source.image_from() == Some(other.lineage_id.as_str())
                || other.config.source.image_from() == Some(shipped.lineage_id.as_str())
        });
        for other in sharing {
            let other = crate::scope::service_name(other)?;
            if !named.contains(&other) {
                named.push(other);
            }
        }
    }
    Ok(())
}

/// Freeze a Deployment of `saved` over `scope`, diffed against `landing`: its
/// target nodes, checked to lower to a Deploy Intent. Generated domains expand
/// under `cluster_domain`; a plan, which has none, checks the rest. A preview's
/// lowers as `opening` opens it.
#[expect(clippy::too_many_arguments, reason = "each is one input of the freeze")]
pub(crate) fn freeze(
    environment: &EnvironmentId,
    organization: &OrganizationId,
    saved: &SavedEnvironmentIntent,
    landing: &Landing<'_>,
    scope: Scope<'_>,
    namespace: Namespace,
    cluster_domain: Option<&Hostname>,
    opening: Option<&super::Opening>,
) -> Result<Frozen, RpcError> {
    let Scope {
        targeting,
        retire,
        losses,
    } = scope;
    let full = targeting.is_full();
    let (services, every_saved): (&[ServiceName], bool) = match &targeting {
        Targeting::Full { .. } => (&[], false),
        Targeting::Named(narrow) => (narrow.services, narrow.every_saved),
    };
    let dropped = landing.dropped(saved);
    if !full && services.is_empty() && retire.is_empty() {
        return Err(error::invalid(
            "A targeted Deployment names no Service",
            json!({}),
        ));
    }
    let changed = |service: &SavedServiceIntent| changed(saved, landing, service);
    let mut named = services.to_vec();
    if every_saved {
        for service in saved.services.iter().filter(|service| changed(service)) {
            let name = crate::scope::service_name(service)?;
            if !named.contains(&name) {
                named.push(name);
            }
        }
    }
    ship_shared_images(saved, &mut named)?;
    let services = named.as_slice();
    let mut removals = ServiceRemovals::default();
    for (at, gone) in retire.iter().enumerate() {
        let running = |name: &ServiceName| {
            saved
                .services
                .iter()
                .any(|service| service.config.private_dns == *name)
        };
        let held = saved
            .services
            .iter()
            .any(|service| service.id == gone.id.as_str());
        // Only a full Deployment tears down, beside a Service it ships, what that
        // one no longer runs as.
        if held && !full
            || retire.iter().take(at).any(|earlier| earlier.id == gone.id)
            || gone.runtimes.iter().any(running)
        {
            return Err(error::invalid(
                format!("Service {} can't be removed by this Deployment", gone.name),
                json!({ "service": gone.id }),
            ));
        }
        removals.extend(gone.runtimes.iter().cloned());
    }
    let holds =
        |service: &SavedServiceIntent| retire.iter().find(|gone| gone.id.as_str() == service.id);
    let mut nodes: Vec<TargetNode> = if full {
        let shipping = |service: &SavedServiceIntent| {
            let mut node = TargetNode::ships(service)?;
            if let (Some(gone), TargetNode::Service { removals, .. }) = (holds(service), &mut node)
            {
                removals.extend(gone.runtimes.iter().cloned());
            }
            Ok(node)
        };
        // A dropped Service that ran is its teardown; one that never ran is just gone.
        let tearing_down = |service: &SavedServiceIntent| {
            holds(service).map_or_else(|| TargetNode::ships(service), TargetNode::retire)
        };
        // A teardown of a Service nothing may run is one a failed attempt left behind.
        let left_behind = retire.iter().filter(|gone| {
            !dropped
                .services
                .iter()
                .chain(&saved.services)
                .any(|service| service.id == gone.id.as_str())
        });
        saved
            .services
            .iter()
            .map(shipping)
            .chain(dropped.services.iter().map(tearing_down))
            .chain(left_behind.map(TargetNode::retire))
            .collect::<Result<_, _>>()?
    } else {
        services
            .iter()
            .map(|name| {
                saved
                    .services
                    .iter()
                    .find(|service| service.slug == name.as_str())
                    .map(TargetNode::ships)
                    .transpose()?
                    .ok_or_else(|| {
                        let staged = dropped
                            .services
                            .iter()
                            .any(|service| service.slug == name.as_str());
                        error::not_found(
                            if staged {
                                format!("Service {name} is staged for removal; a full Deploy removes it")
                            } else {
                                format!("No Service named {name} to deploy")
                            },
                            json!({ "services": saved.services.iter().map(|service| &service.slug).collect::<Vec<_>>() }),
                        )
                    })
            })
            .chain(retire.iter().map(TargetNode::retire))
            .collect::<Result<Vec<_>, _>>()?
    };
    let shipping = Ships {
        targeting: targeting.map(|_| services.to_vec()),
        removals,
    };
    // Live values resolve at claim; checking without them is the same.
    let lowered = lower(
        environment,
        saved,
        (&BTreeSet::new(), &BTreeMap::new(), &BTreeMap::new()),
        &shipping,
        (namespace.clone(), cluster_domain),
        organization,
        opening,
    )?;
    if !full {
        // The planner also ships, at its Saved snapshot, each Service the named ones
        // reference. Each is a node, changed or not, so the version a Device signs for
        // it is the one that runs and the one Applied State records.
        let shipped = &lowered.shipped;
        let referenced: Vec<TargetNode> = saved
            .services
            .iter()
            .filter(|service| {
                shipped.contains(&service.config.private_dns)
                    && !nodes.iter().any(|node| node.id() == service.id)
            })
            .map(TargetNode::ships)
            .collect::<Result<_, _>>()?;
        nodes.extend(referenced);
    }
    // A full Deploy applies every Volume; a narrowed one those its Services mount.
    let mounted = |volume: &SavedVolumeIntent| {
        saved.services.iter().any(|service| {
            nodes.iter().any(|node| node.id() == service.id)
                && service
                    .volume_attachments
                    .iter()
                    .any(|mount| mount.volume_resource_id == volume.resource_id)
        })
    };
    // Shipping every Saved change, it also ships a changed one nothing mounts.
    let kept: Vec<TargetNode> = saved
        .volumes
        .iter()
        .filter(|volume| full || mounted(volume) || every_saved && !landing.settled_volume(volume))
        .map(|volume| TargetNode::volume(volume, None))
        .collect::<Result<_, _>>()?;
    nodes.extend(kept);
    let applies = |config: &SavedConfigIntent| {
        let targeted: Vec<bool> = saved
            .services
            .iter()
            .filter(|service| {
                service
                    .config_attachments
                    .iter()
                    .any(|mount| mount.config_resource_id == config.resource_id)
            })
            .map(|service| nodes.iter().any(|node| node.id() == service.id))
            .collect();
        let fresh = !landing
            .configs()
            .any(|old| old.resource_id == config.resource_id);
        targeted.contains(&true) && (fresh || !targeted.contains(&false))
    };
    let configs: Vec<TargetNode> = saved
        .configs
        .iter()
        .filter(|config| {
            full || applies(config)
                || every_saved
                    && !saved.services.iter().any(|service| {
                        service
                            .config_attachments
                            .iter()
                            .any(|mount| mount.config_resource_id == config.resource_id)
                    })
                    && !landing.settled_config(config)
        })
        .chain(dropped.configs.iter().filter(|_| full || every_saved))
        .map(TargetNode::config)
        .collect::<Result<_, _>>()?;
    nodes.extend(configs);
    if !full {
        let unmounted = unmounted(saved, landing, &nodes)?;
        nodes.extend(unmounted);
    }
    let ships = |id: &str| nodes.iter().any(|node| node.id() == id);
    let unmounts = |loss: &&VolumeLoss| {
        full || landing
            .services()
            .filter(|service| {
                service
                    .volume_attachments
                    .iter()
                    .any(|mount| mount.volume_resource_id == loss.volume.id.as_str())
            })
            .all(|service| ships(&service.id))
    };
    let removed: Vec<TargetNode> = losses
        .iter()
        .filter(unmounts)
        .map(|loss| {
            let volume = landing
                .volumes()
                .find(|volume| volume.resource_id == loss.volume.id.as_str())
                .ok_or_else(|| error::corrupt("Applied State"))?;
            TargetNode::volume(volume, Some(loss.deletes.clone()))
        })
        .collect::<Result<_, _>>()?;
    nodes.extend(removed);
    let sourceless = saved
        .services
        .iter()
        .filter(|service| {
            matches!(service.config.source, ServiceSource::Empty { .. })
                && nodes.iter().any(|node| node.id() == service.id)
        })
        .map(|service| service.slug.clone())
        .collect();
    Ok(Frozen {
        nodes,
        targeting: shipping.targeting.map(|_| lowered.shipped),
        namespace,
        cluster_domain: cluster_domain.cloned(),
        sourceless,
    })
}

/// Each Config `saved` drops of `landing` that `nodes` don't ship yet but leave
/// with: a removed Config goes with the Services that may run mounting it, once
/// `nodes` ship every one.
pub(super) fn unmounted(
    saved: &SavedEnvironmentIntent,
    landing: &Landing<'_>,
    nodes: &[TargetNode],
) -> Result<Vec<TargetNode>, RpcError> {
    let ships = |id: &str| nodes.iter().any(|node| node.id() == id);
    landing
        .dropped(saved)
        .configs
        .iter()
        .filter(|old| {
            let targeted: Vec<bool> = landing
                .services()
                .filter(|service| {
                    service
                        .config_attachments
                        .iter()
                        .any(|mount| mount.config_resource_id == old.resource_id)
                })
                .map(|service| ships(&service.id))
                .collect();
            !ships(&old.resource_id) && targeted.contains(&true) && !targeted.contains(&false)
        })
        .map(TargetNode::config)
        .collect()
}

/// A Deployment lowered at claim.
pub(crate) struct Lowered {
    /// The lowering input the runner lowers again once it built.
    pub(crate) input: LowerDeploymentInput,
    pub(crate) intent: DeployIntent,
    /// The Services a narrowed Deploy ships once its builds and uploads land: the
    /// named ones and what they reference. Empty for a full Deploy.
    pub(crate) shipped: BTreeSet<ServiceName>,
    /// Service variables a secret without a value or a broken reference left out,
    /// then Config file references whose resolved value may break the file or is
    /// left empty.
    pub(crate) warnings: Vec<DeploymentWarning>,
}

impl Lowered {
    /// The specs it creates: a `narrowed` one only those it ships, while the rest ride
    /// along unchanged.
    pub(crate) fn created(self, narrowed: bool) -> Vec<ployz_core::RequestedServiceSpec> {
        let mut target = self.intent.target;
        if narrowed {
            target.retain(|spec| self.shipped.contains(&spec.name));
        }
        target
    }
}

/// `saved` compiled, and its variables and Config files resolved as [`lower`]
/// resolves them.
fn resolve(
    environment: &EnvironmentId,
    saved: &SavedEnvironmentIntent,
    cluster_domain: Option<&Hostname>,
) -> Result<
    (
        ployz_core::config::CompiledEnvironmentIntent,
        variables::Resolved,
    ),
    RpcError,
> {
    let compiled = compile_environment_intent(
        environment.as_str(),
        crate::domain::expand(saved, cluster_domain),
    );
    let resolved = variables::resolve(&compiled, environment)?;
    Ok((compiled, resolved))
}

/// Lower Saved revision `saved` to the Deploy Intent of a Deployment that
/// `ships` into its Namespace, with generated domains under the
/// Cluster Domain. Variables and Config files resolve here. A value sealed in the browser for `environment`
/// reaches its Service unopened, with the identity the Machine opens it under from
/// `organization`. `deployed` names the Volumes Applied State holds.
///
/// A preview's revision lowers as `opening` opens it: as its start-from's copy, sealed
/// for the start-from.
pub(super) fn lower(
    environment: &EnvironmentId,
    saved: &SavedEnvironmentIntent,
    (deployed, born, first_copies): (
        &BTreeSet<String>,
        &BTreeMap<String, ployz_core::VolumeBirth>,
        &BTreeMap<String, ployz_core::MachineId>,
    ),
    ships: &Ships,
    (namespace, cluster_domain): (Namespace, Option<&Hostname>),
    organization: &OrganizationId,
    opening: Option<&super::Opening>,
) -> Result<Lowered, RpcError> {
    let opened = opening.map(|opening| opening.open(saved, (deployed, first_copies)));
    let (environment, saved, (deployed, born, first_copies)) = match (opening, &opened) {
        (Some(opening), Some(opened)) => (
            &opening.parent,
            &opened.intent,
            (&opened.deployed, &opened.born, &opened.first_copies),
        ),
        _ => (environment, saved, (deployed, born, first_copies)),
    };
    let (compiled, mut resolved) = resolve(environment, saved, cluster_domain)?;
    let removals = &ships.removals;
    let (narrowed, services, prune): (bool, &[ServiceName], _) = match &ships.targeting {
        Targeting::Full { prune } => (
            false,
            &[],
            if *prune {
                PruneScope::Namespace
            } else {
                PruneScope::Removals
            },
        ),
        Targeting::Named(services) => (true, services.as_slice(), PruneScope::Namespace),
    };
    let lineages: BTreeMap<String, String> = compiled
        .variable_producers
        .iter()
        .map(|producer| (producer.owner_lineage_id.clone(), producer.owner_id.clone()))
        .collect();
    let targeted: Vec<&str> = saved
        .services
        .iter()
        .filter(|service| services.iter().any(|name| name.as_str() == service.slug))
        .map(|service| service.id.as_str())
        .collect();
    for service in &saved.services {
        if (!narrowed || targeted.contains(&service.id.as_str()))
            && let Some(env) = resolved.env.get(&service.id)
        {
            variables::refuse_too_big(service.config.private_dns.as_str(), env)?;
        }
    }
    let names: BTreeSet<&ServiceName> = saved
        .services
        .iter()
        .map(|service| &service.config.private_dns)
        .collect();
    for service in &saved.services {
        if let Some(after) = service
            .config
            .after
            .iter()
            .find(|after| !names.contains(after))
        {
            return Err(error::invalid(
                format!(
                    "This Environment can't deploy: {} starts after {after}, which isn't a Service in this Environment.",
                    service.config.private_dns
                ),
                json!({ "path": "after" }),
            ));
        }
    }
    let snapshots: Vec<(ServiceConfig, LowerDeploymentSnapshot)> = compiled
        .node_snapshots
        .into_iter()
        .filter_map(|node| match node.snapshot.0 {
            CompiledNodeConfig::Service(config)
                if narrowed
                    && matches!(
                        config.settings.source,
                        ServiceSource::Git { .. } | ServiceSource::ImageFrom { .. }
                    )
                    && !targeted.contains(&node.node_id.as_str()) =>
            {
                None
            }
            CompiledNodeConfig::Service(config) => Some((
                *config,
                LowerDeploymentSnapshot {
                    resolved_env: resolved.env.remove(&node.node_id).unwrap_or_default(),
                    setup_commands: Vec::new(),
                    service_id: Some(node.node_id),
                    config: Value::Null,
                    replicas: None,
                    built_with: None,
                },
            )),
            CompiledNodeConfig::Volume(_) | CompiledNodeConfig::Config(_) => None,
        })
        .collect();
    let selected = if narrowed {
        saved
            .services
            .iter()
            .filter(|service| services.iter().any(|name| name.as_str() == service.slug))
            .map(|service| service.config.private_dns.clone())
            .chain(removals.iter().cloned())
            .map(|name| ServiceAttempt { name })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let slugs: BTreeMap<&str, &str> = saved
        .services
        .iter()
        .map(|service| (service.lineage_id.as_str(), service.slug.as_str()))
        .collect();
    let mut warnings: Vec<(Vec<&ServiceName>, DeploymentWarning)> = snapshots
        .iter()
        .filter_map(|(config, snapshot)| {
            let id = snapshot.service_id.as_deref()?;
            let service = saved
                .services
                .iter()
                .find(|service| service.id == id)
                .and_then(|service| ServiceName::parse(service.slug.as_str()).ok())
                .unwrap_or_else(|| config.settings.private_dns.clone());
            let not_set = resolved.not_set.remove(id).unwrap_or_default();
            let broken = resolved.broken.remove(id).unwrap_or_default();
            let left_out = not_set
                .into_iter()
                .map(|not_set| {
                    // The deepest variable on the way this Environment has a name for.
                    let reads = not_set.reads.and_then(|read| {
                        read.path.iter().rev().find_map(|(lineage, key)| {
                            let owner = slugs.get(lineage.as_str()).copied()?;
                            Some((format!("{owner}.{key}"), false))
                        })
                    });
                    (not_set.variable, false, reads)
                })
                .chain(broken.into_iter().map(|variable| (variable, true, None)))
                .map(|(variable, broken, reads)| {
                    let (reads, sealed_elsewhere) =
                        reads.map_or((None, false), |(reads, elsewhere)| (Some(reads), elsewhere));
                    (
                        vec![&config.settings.private_dns],
                        DeploymentWarning::NotSet {
                            service: service.clone(),
                            variable,
                            broken,
                            reads,
                            sealed_elsewhere,
                        },
                    )
                })
                .collect::<Vec<_>>();
            Some(left_out)
        })
        .flatten()
        .collect();
    let mut configs = Vec::new();
    for config in &saved.configs {
        let mounting: Vec<&SavedServiceIntent> = saved
            .services
            .iter()
            .filter(|service| {
                service
                    .config_attachments
                    .iter()
                    .any(|mount| mount.config_resource_id == config.resource_id)
            })
            .collect();
        if !snapshots.iter().any(|(_, snapshot)| {
            snapshot
                .service_id
                .as_deref()
                .is_some_and(|id| mounting.iter().any(|service| service.id == id))
        }) {
            continue;
        }
        let mounts: Vec<&ServiceName> = mounting
            .iter()
            .map(|service| &service.config.private_dns)
            .collect();
        let mut files = resolved
            .configs
            .remove(&config.resource_id)
            .unwrap_or_default();
        let mut lowered = BTreeMap::new();
        for (name, file) in &config.files {
            let resolved = files.remove(name).ok_or_else(|| error::corrupt("Config"))?;
            let shown = |reference: &ployz_core::config::FragileReference| match &reference.owner {
                ValuePartOwner::Service { lineage_id } => match slugs.get(lineage_id.as_str()) {
                    Some(slug) => format!("{slug}.{}", reference.key),
                    None => reference.key.clone(),
                },
                ValuePartOwner::Self_ => reference.key.clone(),
            };
            warnings.extend(resolved.fragile.iter().map(|reference| {
                (
                    mounts.clone(),
                    DeploymentWarning::Fragile {
                        config: config.name.clone(),
                        file: name.clone(),
                        variable: shown(reference),
                    },
                )
            }));
            let not_set = resolved.not_set.iter().map(|reference| (reference, false));
            let broken = resolved.broken.iter().map(|reference| (reference, true));
            warnings.extend(not_set.chain(broken).map(|(reference, broken)| {
                (
                    mounts.clone(),
                    DeploymentWarning::NotSetInFile {
                        config: config.name.clone(),
                        file: name.clone(),
                        secret: shown(reference),
                        broken,
                    },
                )
            }));
            lowered.insert(
                name.clone(),
                LowerDeploymentConfigFile {
                    content: resolved.content,
                    mode: file.mode,
                    uid: file.uid,
                    gid: file.gid,
                },
            );
        }
        configs.push(LowerDeploymentConfig {
            config_resource_id: config.resource_id.clone(),
            name: config.name.clone(),
            references: config
                .files
                .values()
                .flat_map(|file| file.referenced_lineages())
                .map(str::to_owned)
                .collect(),
            files: lowered,
        });
    }
    for service in &saved.services {
        if narrowed && !targeted.contains(&service.id.as_str()) {
            continue;
        }
        let mounted: Vec<&LowerDeploymentConfig> = configs
            .iter()
            .filter(|config| {
                service
                    .config_attachments
                    .iter()
                    .any(|mount| mount.config_resource_id == config.config_resource_id)
            })
            .collect();
        let bytes = mounted
            .iter()
            .flat_map(|config| config.files.values())
            .map(|file| file.content.len())
            .sum();
        let names: Vec<&ConfigName> = mounted.iter().map(|config| &config.name).collect();
        let name = crate::scope::service_name(service)?;
        if let Some(error) = crate::config_item::mounts_too_much(&name, &names, bytes) {
            return Err(error);
        }
    }
    let input = |snapshots: Vec<LowerDeploymentSnapshot>| LowerDeploymentInput {
        region: saved.region.clone(),
        namespace: namespace.clone(),
        snapshots,
        volumes: saved
            .volumes
            .iter()
            .map(|volume| LowerDeploymentVolume {
                volume_resource_id: volume.resource_id.clone(),
                storage: volume.storage,
                deployed: deployed.contains(&volume.resource_id),
                birth: born.get(&volume.resource_id).cloned(),
                first_copy: first_copies.get(&volume.resource_id).copied(),
                moved_from: volume
                    .restored_from
                    .as_ref()
                    .and_then(|from| Some((from.volume.clone(), from.moved?))),
                shared_writes: volume.shared_writes,
            })
            .collect(),
        lineages: lineages.clone(),
        selected: Some(selected.clone()),
        configs: configs.clone(),
        removals: removals.clone(),
        prune,
        cluster_domain: cluster_domain
            .and_then(|cluster| ployz_core::IngressHost::parse(cluster.as_str()).ok()),
        sealed_for: Some(SealedFor {
            organization: organization.as_str().to_owned(),
            environment: environment.uuid(),
        }),
    };
    let builder_method = |config: &ServiceConfig| match config.settings.source.image_from() {
        Some(lineage) => saved
            .services
            .iter()
            .find(|service| service.lineage_id == lineage)
            .map_or(config.settings.build.build_method, |from| {
                from.config.build.build_method
            }),
        None => config.settings.build.build_method,
    };
    // `uploaded` also gives each named source-less Service the image its upload
    // builds, as the SDK's preparation does.
    let with = |built_later: bool, uploaded: &dyn Fn(&str) -> bool| {
        snapshots
            .iter()
            .map(|(config, snapshot)| {
                let build = built_later
                    && match config.settings.source {
                        ServiceSource::Git { .. } | ServiceSource::ImageFrom { .. } => true,
                        ServiceSource::Empty { .. } => {
                            snapshot.service_id.as_deref().is_some_and(uploaded)
                        }
                        ServiceSource::Image { .. } => false,
                    };
                LowerDeploymentSnapshot {
                    config: json_value(&if build { built(config) } else { config.clone() }),
                    built_with: build.then(|| builder_method(config)),
                    ..snapshot.clone()
                }
            })
            .collect()
    };
    let checked = |snapshots| {
        lower_deployment(input(snapshots)).map_err(|error| {
            error::invalid(
                format!("This Environment can't deploy: {}", error.message),
                json!({ "path": error.path }),
            )
        })
    };
    let none = |_: &str| false;
    let intent = checked(with(true, &none))?;
    // Only the Services this Deploy ships, the named ones and what they reference;
    // the rest ride along unchanged.
    let shipped: BTreeSet<ServiceName> = if narrowed {
        checked(with(true, &|id| targeted.contains(&id)))?
            .applied_names()
            .into_iter()
            .cloned()
            .collect()
    } else {
        BTreeSet::new()
    };
    // A Legacy secret that reaches a Service this Deploy ships, or a Config one of
    // them mounts, waits for the reseal: leaving it out would drop a value the
    // Service holds.
    let deploys =
        |service: &SavedServiceIntent| !narrowed || shipped.contains(&service.config.private_dns);
    let waiting = resolved.legacy.iter().find(|read| {
        saved
            .services
            .iter()
            .filter(|service| deploys(service))
            .any(|service| match &read.reader {
                variables::LegacyReader::Service(id) => service.id == *id,
                variables::LegacyReader::Config(id) => service
                    .config_attachments
                    .iter()
                    .any(|mount| mount.config_resource_id == *id),
            })
    });
    if let Some(read) = waiting {
        let owner = saved
            .services
            .iter()
            .find(|service| service.id == read.owner)
            .map_or("", |service| service.slug.as_str());
        return Err(awaiting_reseal(owner, &read.key));
    }
    let warnings: Vec<DeploymentWarning> = warnings
        .into_iter()
        .filter(|(services, _)| !narrowed || services.iter().any(|name| shipped.contains(*name)))
        .map(|(_, warning)| warning)
        .collect();
    refuse_pending(environment, saved, &warnings, deploys)?;
    Ok(Lowered {
        input: input(with(false, &none)),
        shipped,
        intent,
        warnings,
    })
}

/// Refuse a Deploy that would leave out a Pending value: a sealed value made in a
/// person's browser, which a copy brought without its value. The details list each of
/// `saved`'s, with what the dashboard needs to make and seal them all before it plans
/// again. `invalid_argument`, so a claim fails the Deployment rather than queue it.
fn refuse_pending(
    environment: &EnvironmentId,
    saved: &SavedEnvironmentIntent,
    warnings: &[DeploymentWarning],
    deploys: impl Fn(&SavedServiceIntent) -> bool,
) -> Result<(), RpcError> {
    let mut pending = Vec::new();
    for service in &saved.services {
        for variable in &service.variables {
            let made = match &variable.value {
                ployz_core::config::VariableValue::Pending { generator } => Ok(generator),
                ployz_core::config::VariableValue::AwaitsInput { input, rules } => {
                    Err((input, rules))
                }
                ployz_core::config::VariableValue::Plain { .. }
                | ployz_core::config::VariableValue::Generated { .. }
                | ployz_core::config::VariableValue::Arriving { .. }
                | ployz_core::config::VariableValue::Sealed { .. }
                | ployz_core::config::VariableValue::NotSet => continue,
            };
            pending.push((
                format!("{}.{}", service.slug, variable.key),
                service,
                variable,
                made,
            ));
        }
    }
    let left_out = |warning: &DeploymentWarning| match warning {
        DeploymentWarning::NotSet {
            service,
            variable,
            reads,
            ..
        } => Some(
            reads
                .clone()
                .unwrap_or_else(|| format!("{service}.{variable}")),
        ),
        DeploymentWarning::NotSetInFile { secret, .. } => Some(secret.clone()),
        DeploymentWarning::Fragile { .. }
        | DeploymentWarning::IngressNotServing { .. }
        | DeploymentWarning::IngressUnchecked { .. }
        | DeploymentWarning::Deploy { .. }
        | DeploymentWarning::Unrecognized(_) => None,
    };
    let reads_pending_public = || {
        saved
            .services
            .iter()
            .filter(|reader| deploys(reader))
            .flat_map(|reader| {
                let mounted = reader.config_attachments.iter().flat_map(|mount| {
                    saved
                        .configs
                        .iter()
                        .filter(move |config| config.resource_id == mount.config_resource_id)
                        .flat_map(|config| config.files.values())
                        .flat_map(|file| &file.content)
                });
                reader
                    .variables
                    .iter()
                    .flat_map(|variable| variable.value.parts())
                    .chain(mounted)
            })
            .filter_map(ployz_core::config::ValuePart::service_ref)
            .find_map(|(lineage, key)| {
                pending.iter().find_map(|(name, owner, _, made)| {
                    let Ok(ployz_core::config::Generator::Keypair(keypair)) = made else {
                        return None;
                    };
                    (owner.lineage_id == lineage
                        && keypair.public_variable().eq_ignore_ascii_case(key))
                    .then(|| name.clone())
                })
            })
    };
    let Some(needed) = warnings
        .iter()
        .filter_map(left_out)
        .find(|name| pending.iter().any(|(pending, ..)| pending == name))
        .or_else(reads_pending_public)
    else {
        return Ok(());
    };
    let typed = pending
        .iter()
        .any(|(name, .., made)| *name == needed && made.is_err());
    let pending: Vec<Value> = pending
        .into_iter()
        .map(|(_, service, variable, made)| match made {
            Ok(generator) => json!({
                "service": service.slug,
                "id": service.id,
                "key": variable.key,
                "generated": generator.to_string(),
            }),
            Err((input, rules)) => {
                let mut item = json!({
                    "service": service.slug,
                    "id": service.id,
                    "key": variable.key,
                    "input": input,
                });
                if !rules.is_empty()
                    && let Some(fields) = item.as_object_mut()
                {
                    fields.insert("rules".to_owned(), json!(rules));
                }
                item
            }
        })
        .collect();
    let message = if typed {
        crate::variables::awaiting_input(&needed)
    } else {
        crate::variables::awaiting_dashboard(&needed)
    };
    Err(error::invalid(
        message,
        json!({ "variable": needed, "environment": environment.as_str(), "pending": pending }),
    ))
}

/// A Legacy secret, which no Machine opens. `invalid_argument`, so a claim fails the
/// Deployment rather than leave it queued.
fn awaiting_reseal(service: &str, key: &str) -> RpcError {
    let variable = format!("{service}.{key}");
    if key == "PORT" {
        return error::invalid(
            format!(
                "{variable} was sealed before Ployz 0.4, and PORT can't be sealed now: Ployz reads it to route traffic. \
                 Set {variable} again as plain text, then deploy"
            ),
            json!({ "variable": variable, "reseal": "pending" }),
        );
    }
    error::invalid(
        format!(
            "{variable} is waiting for Ployz Cloud to reseal it for the Cluster, and this Deploy would leave it out. \
             Cloud reseals such values when its worker starts. Deploy again in a minute, or set {variable} again"
        ),
        json!({ "variable": variable, "reseal": "pending" }),
    )
}

/// `config` with a Git or empty source replaced by the image its build or upload
/// will produce, as the SDK's preparation does once it built it.
pub(super) fn built(config: &ServiceConfig) -> ServiceConfig {
    let mut config = config.clone();
    if matches!(
        config.settings.source,
        ServiceSource::Git { .. } | ServiceSource::Empty { .. } | ServiceSource::ImageFrom { .. }
    ) {
        config.settings.source = ServiceSource::pending(&config.settings.private_dns);
        config.settings.update = None;
    }
    config
}

pub(crate) fn json_value(value: &impl Serialize) -> Value {
    serde_json::to_value(value).expect("lowering input is JSON")
}
