use crate::cluster::{Call, Deadline};
use crate::deploy::cleanup::Handoffs;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, SystemTime};

use clap::ArgMatches;
use futures_util::future::join_all;
use ipnet::Ipv4Net;
use ployz_core::baton::{BatonStatusRequest, Record};
use ployz_core::{
    Asked, ContainerAddress, ContainerId, ContainerObservation, CopyRotation, DockerVolumeName,
    LiveServices, MachineId, MachineName, MachineObservation, MachineTarget, MembershipObservation,
    Namespace, QualifiedService, ReadLiveRoutesRequest, ReadRoutedAddressesRequest, RouteQuestion,
    RoutedAddresses, RoutesRead, RpcError, RpcErrorCode, ServiceContainer, ServiceMode,
    ServiceName, ServiceObservation, ServingContainer, Unacked, op, publishes_hostname_anywhere,
    routes_all, routes_none, serving_containers,
};
use ployz_store::{DeploymentStatus, DeploymentSummary, VolumeName};

use super::route::{self, Reach, Unreached};
use super::shared::disk;
use super::status::model::{Attention, NotServingCopy, Subject};
use super::{Error, leaf_matches};
use crate::cloud::login::LoginError;
use crate::context::ContextError;
use crate::deploy::cleanup::ROUTE_WITHIN;

pub(super) const UNCHECKED: &str =
    "Could not check which copies serve or which Servers picked up the new copies";

/// A routed-address read answers from memory. A slow one warns rather than holding up the listing.
const ROUTED_READ_TIMEOUT: Duration = Duration::from_secs(3);
/// Docker's restart policy counts a run shorter than this as a failed start, so a copy it
/// restarted less than this long ago has not shown that it stays up.
const RESTART_SETTLE: Duration = Duration::from_secs(10);

/// What the Server check found, and whether it could not see every Server.
pub(super) struct ServerCheck {
    pub(super) attention: Vec<Attention>,
    pub(super) partial: bool,
}

/// `deployed` maps each deployed Service's name to the name its containers carry, and
/// `authored` names every Service in Working State, when the Store says.
pub(super) fn attention(
    root: &ArgMatches,
    namespace: &Namespace,
    deployed: &BTreeMap<ServiceName, ServiceName>,
    authored: Option<&BTreeSet<ServiceName>>,
    volumes: BTreeMap<DockerVolumeName, VolumeName>,
    deploying: &[DeploymentSummary],
) -> ServerCheck {
    let leaf = leaf_matches(root);
    let context = leaf.get_one::<String>("context").map(String::as_str);
    let named = route::names_cluster(leaf);
    let rolling_out = rolling_out(deploying);
    let observed = super::runtime()
        .map_err(Unreached::from)
        .and_then(|runtime| {
            runtime.block_on(async {
                match route::reach_or_silent(leaf, context).await? {
                    Some(Reach::Dial(mut client)) => {
                        let machines = client.machines().await.map_err(Error::from)?;
                        let down_with_full_disk = client.down_with_full_disk(&machines).await;
                        let observed = observe(
                            &client,
                            machines,
                            down_with_full_disk,
                            namespace,
                            rolling_out,
                        )
                        .await?;
                        Ok(Some(Some(observed)))
                    }
                    Some(Reach::Ask(_)) if crate::agent_login::acting() => Ok(Some(None)),
                    Some(Reach::Ask(_)) => Ok(None),
                    None => Ok(None),
                }
            })
        });
    match observed {
        Ok(Some(None)) => {
            crate::ui::warn(
                "An agent login reads through Ployz Cloud, so ployz status didn't check your servers.",
            );
            ServerCheck {
                attention: Vec::new(),
                partial: true,
            }
        }
        Ok(Some(Some(observed))) => {
            let up = observed
                .machines
                .iter()
                .filter(|observed| observed.membership != MembershipObservation::Down)
                .cloned()
                .collect::<Vec<_>>();
            let full = disk_attention(&up)
                .into_iter()
                .chain(storage_attention(&up, chrono::Utc::now()))
                .collect::<Vec<_>>();
            let check = judge(
                observed,
                namespace,
                SystemTime::now(),
                deployed,
                authored,
                volumes,
                |words| super::store::next(leaf, words),
            );
            check.warn();
            ServerCheck {
                partial: check.partial(),
                attention: check.attention.into_iter().chain(full).collect(),
            }
        }
        Ok(None) => ServerCheck {
            attention: Vec::new(),
            partial: false,
        },
        Err(Unreached {
            silent: Some(silent),
            ..
        }) => ServerCheck {
            attention: vec![Attention::new(
                Some(Subject::Unanswered {
                    servers: silent.names().to_vec(),
                }),
                "no_server_answers",
                format!("{silent}. {}", silent.next()),
            )],
            partial: true,
        },
        Err(Unreached { error, .. }) if !named && nothing_set_up(&error) => ServerCheck {
            attention: Vec::new(),
            partial: false,
        },
        Err(Unreached { error, .. }) => {
            crate::ui::warn_cause(UNCHECKED, &error);
            ServerCheck {
                attention: Vec::new(),
                partial: true,
            }
        }
    }
}

fn storage_attention(
    machines: &[MachineObservation],
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<Attention> {
    super::shared::health::storage_stuck_all(machines)
        .into_iter()
        .map(|stuck| {
            Attention::new(
                Some(Subject::StorageNotAnswering {
                    machine: stuck.machine.clone(),
                }),
                "storage_not_answering",
                stuck.reason(now),
            )
        })
        .collect()
}

fn disk_attention(machines: &[MachineObservation]) -> Vec<Attention> {
    disk::disk_warnings(machines)
        .into_iter()
        .map(|warning| match warning {
            disk::DiskWarning::Full(machine) => Attention::new(
                Some(Subject::DiskFull {
                    machine: machine.clone(),
                }),
                "disk_full",
                warning.reason(),
            ),
            disk::DiskWarning::UnderBuildFloor(machine) => Attention::new(
                Some(Subject::UnderBuildFloor {
                    machine: machine.clone(),
                }),
                "build_cache_pressure",
                warning.reason(),
            ),
        })
        .collect()
}

fn rolling_out(deploying: &[DeploymentSummary]) -> Option<String> {
    deploying
        .iter()
        .find(|deployment| {
            matches!(
                deployment.status,
                DeploymentStatus::Running | DeploymentStatus::Cancelling
            )
        })
        .map(DeploymentSummary::label)
}

fn nothing_set_up(error: &Error) -> bool {
    let Some(source) = std::error::Error::source(error) else {
        return false;
    };
    source
        .downcast_ref::<ContextError>()
        .is_some_and(|error| *error == ContextError::NoConfig)
        || source
            .downcast_ref::<LoginError>()
            .is_some_and(|error| matches!(error, LoginError::SignedOut))
}

struct Observed {
    machines: Vec<MachineObservation>,
    down_with_full_disk: BTreeSet<MachineId>,
    copies: Copies,
}

enum Copies {
    RollingOut(String),
    Unlisted(Error),
    Listed {
        live: LiveServices<RpcError>,
        /// Each Service of the namespace that has serving copies, with its routes as
        /// one Server reads them.
        reads: Vec<(ServiceObservation, Result<RoutesRead, RpcError>)>,
        /// Each routed-address read, taken before the listing from every Machine it asks.
        routed: BTreeMap<MachineId, Result<RoutedAddresses, RpcError>>,
        handed: SuccessorByGiver,
    },
}

type SuccessorByGiver = BTreeMap<(MachineId, QualifiedService), MachineId>;

pub(super) fn start_anyway_volumes(
    namespace: &Namespace,
    listings: &[ployz_store::VolumeListing],
) -> BTreeMap<DockerVolumeName, VolumeName> {
    listings
        .iter()
        .filter_map(|moved| {
            let restore =
                (moved.restore.as_ref()).filter(|r| r.moved && !moved.mounts.is_empty())?;
            let from = restore.from.as_ref()?;
            let left = listings
                .iter()
                .find(|listing| &listing.volume.name == from)?;
            let docker = ployz_store::docker_volume(namespace, left.volume.id.as_str()).ok()?;
            Some((docker, moved.volume.name.clone()))
        })
        .collect()
}

async fn observe(
    client: &crate::connect::Client,
    machines: Vec<MachineObservation>,
    down_with_full_disk: BTreeSet<MachineId>,
    namespace: &Namespace,
    rolling_out: Option<String>,
) -> Result<Observed, Error> {
    if let Some(deployment) = rolling_out {
        return Ok(Observed {
            machines,
            down_with_full_disk,
            copies: Copies::RollingOut(deployment),
        });
    }
    // Read before listing, so a routed copy the listing lacks was removed, not created since.
    let routed = {
        let up = machines
            .iter()
            .filter(|observed| observed.invites_rpc())
            .map(|observed| observed.machine.id);
        join_all(up.map(|machine| async move {
            let routed = client
                .call_shared::<op::ReadRoutedAddresses>(
                    ReadRoutedAddressesRequest {},
                    Call::once()
                        .to(&MachineTarget::from(&machine))
                        .within(Deadline::Target(ROUTED_READ_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error);
            (machine, routed)
        }))
        .await
        .into_iter()
        .collect::<BTreeMap<_, _>>()
    };
    let live = match client.observe_services(&machines).await {
        Ok(live) => live,
        Err(error) => {
            return Ok(Observed {
                machines,
                down_with_full_disk,
                copies: Copies::Unlisted(error.into()),
            });
        }
    };
    let reader = live
        .containers
        .successes
        .first()
        .map(|answered| answered.machine_id);
    let services = live.services().into_iter().filter(|service| {
        service.identity.namespace == *namespace
            && !serving_containers(&service.containers).is_empty()
            && publishes_hostname_anywhere(
                service
                    .containers
                    .iter()
                    .map(ServiceContainer::as_observation),
                &service.identity,
            )
    });
    let services: Vec<ServiceObservation> = services.collect();
    let handed = handed(client, &live, namespace).await;
    let reads = match reader {
        Some(reader) => {
            let questions: Vec<RouteQuestion> = services
                .iter()
                .map(|service| RouteQuestion {
                    token: None,
                    service: service.identity.clone(),
                    asked: Asked::Copies(
                        service
                            .containers
                            .iter()
                            .map(ServiceContainer::as_observation)
                            .filter(|copy| copy.resolved_spec.publishes_hostname())
                            .map(|copy| copy.container_id)
                            .collect(),
                    ),
                    satisfied: BTreeSet::new(),
                    budget_ms: crate::deploy::cleanup::budget(ROUTE_WITHIN),
                    proxies: BTreeSet::new(),
                })
                .collect();
            let read = client
                .call_shared::<op::ReadLiveRoutes>(
                    ReadLiveRoutesRequest {
                        questions,
                        within_ms: u32::try_from(ROUTE_WITHIN.as_millis()).unwrap_or(u32::MAX),
                    },
                    Call::once()
                        .to(&MachineTarget::from(&reader))
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error);
            services
                .into_iter()
                .enumerate()
                .map(|(index, service)| {
                    let read = read
                        .as_ref()
                        .map_err(Clone::clone)
                        .and_then(|read| crate::deploy::answer_of(read, index));
                    (service, read)
                })
                .collect()
        }
        None => Vec::new(),
    };
    Ok(Observed {
        machines,
        down_with_full_disk,
        copies: Copies::Listed {
            live,
            reads,
            routed,
            handed,
        },
    })
}

async fn handed(
    client: &crate::connect::Client,
    live: &LiveServices<RpcError>,
    namespace: &Namespace,
) -> SuccessorByGiver {
    let givers: BTreeSet<MachineId> = (live.containers.successes.iter())
        .flat_map(|answered| &answered.value)
        .filter(|copy| {
            copy.namespace == *namespace
                && copy.handed_off.is_some()
                && copy
                    .resolved_spec
                    .volume_graph()
                    .has_mounted_provisioned_volume()
        })
        .map(|copy| copy.machine_id)
        .collect();
    let read = join_all(givers.into_iter().map(|machine| async move {
        let status = client
            .call_shared::<op::BatonStatus>(
                BatonStatusRequest::default(),
                Call::once()
                    .to(&MachineTarget::from(&machine))
                    .within(Deadline::Target(ROUTED_READ_TIMEOUT)),
            )
            .await;
        status.ok().map(|status| (machine, status.batons))
    }))
    .await;
    read.into_iter()
        .flatten()
        .flat_map(|(machine, batons)| {
            batons.into_iter().filter_map(move |kept| {
                let Record::Passed(passed) = kept.record else {
                    return None;
                };
                Some(((machine, passed.service?), passed.successor?))
            })
        })
        .collect()
}

struct Check {
    attention: Vec<Attention>,
    away_may_hold_copies: bool,
    unseen: Vec<Unseen>,
    names: HashMap<MachineId, MachineName>,
    services: Names,
    volumes: BTreeMap<DockerVolumeName, VolumeName>,
    pool_missing: BTreeSet<MachineId>,
}

/// Each deployed Service by its authored name and the name its containers carry, and every
/// Service in Working State, when the Store says.
struct Names {
    deployed: Vec<(ServiceName, ServiceName)>,
    authored: Option<BTreeSet<ServiceName>>,
}

impl Names {
    fn new(
        deployed: &BTreeMap<ServiceName, ServiceName>,
        authored: Option<&BTreeSet<ServiceName>>,
    ) -> Self {
        Self {
            deployed: deployed
                .iter()
                .map(|(name, runtime)| (name.clone(), runtime.clone()))
                .collect(),
            authored: authored.cloned(),
        }
    }

    /// The authored name of the Service whose containers carry `runtime`.
    fn authored_of<'a>(&'a self, runtime: &'a ServiceName) -> &'a ServiceName {
        self.deployed
            .iter()
            .find(|(_, deployed)| deployed == runtime)
            .map_or(runtime, |(name, _)| name)
    }

    /// The deploy that settles the Service `name`. A Service gone from Working State deploys
    /// only as part of a whole deploy.
    fn deploy_hint(&self, name: &ServiceName, next: impl Fn(&[&str]) -> String) -> String {
        if self
            .authored
            .as_ref()
            .is_some_and(|authored| !authored.contains(name))
        {
            next(&["deploy"])
        } else {
            next(&["deploy", name.as_str()])
        }
    }
}

enum Unseen {
    RollingOut(String),
    Unlisted(Error),
    Unanswered(Vec<MachineId>),
    DockerDown(Vec<MachineId>),
    DaemonSilent(Vec<MachineId>),
    Unreported(BTreeSet<MachineId>),
    /// Live Machines whose daemon can't confirm what their proxy serves.
    Unconfirmed(BTreeSet<MachineId>),
    Unread {
        services: Vec<QualifiedService>,
        error: RpcError,
    },
    /// Live Machines the routes read did not judge; `None` when the Server read did not
    /// know every Machine yet.
    Unjudged {
        services: Vec<QualifiedService>,
        machines: Option<BTreeSet<MachineId>>,
    },
    DownToReader {
        services: Vec<QualifiedService>,
        machines: BTreeSet<MachineId>,
    },
}

struct ServicesByFact<Fact>(Vec<(Fact, Vec<QualifiedService>)>);

impl<Fact: PartialEq> ServicesByFact<Fact> {
    fn add(&mut self, fact: Fact, service: QualifiedService) {
        match self.0.iter_mut().find(|(known, _)| *known == fact) {
            Some((_, services)) => services.push(service),
            None => self.0.push((fact, vec![service])),
        }
    }
}

fn judge(
    observed: Observed,
    namespace: &Namespace,
    now: SystemTime,
    deployed: &BTreeMap<ServiceName, ServiceName>,
    authored: Option<&BTreeSet<ServiceName>>,
    volumes: BTreeMap<DockerVolumeName, VolumeName>,
    next: impl Fn(&[&str]) -> String,
) -> Check {
    let Observed {
        machines,
        down_with_full_disk,
        copies,
    } = observed;
    let away: BTreeSet<MachineId> = machines
        .iter()
        .filter(|observed| {
            matches!(
                observed.membership,
                MembershipObservation::Down | MembershipObservation::Unknown
            )
        })
        .map(|observed| observed.machine.id)
        .collect();
    let mut check = Check {
        attention: machines
            .iter()
            .filter(|observed| away.contains(&observed.machine.id))
            .map(|observed| {
                away_attention(observed, down_with_full_disk.contains(&observed.machine.id))
            })
            .collect(),
        away_may_hold_copies: machines
            .iter()
            .any(|observed| away.contains(&observed.machine.id) && !observed.unarrived()),
        unseen: Vec::new(),
        names: machines
            .iter()
            .map(|observed| (observed.machine.id, observed.machine.name.clone()))
            .collect(),
        services: Names::new(deployed, authored),
        volumes,
        pool_missing: machines
            .iter()
            .filter(|observed| observed.storage_pool_missing())
            .map(|observed| observed.machine.id)
            .collect(),
    };
    let (live, reads, routed, handed) = match copies {
        Copies::RollingOut(deployment) => {
            check.unseen.push(Unseen::RollingOut(deployment));
            return check;
        }
        Copies::Unlisted(error) => {
            check.unseen.push(Unseen::Unlisted(error));
            return check;
        }
        Copies::Listed {
            live,
            reads,
            routed,
            handed,
        } => (live, reads, routed, handed),
    };
    let unanswered: Vec<MachineId> = live
        .containers
        .failures
        .iter()
        .map(|failure| failure.machine_id)
        .chain(live.containers.omissions.iter().copied())
        .filter(|machine| !away.contains(machine))
        .collect();
    let complete = live.containers.failures.is_empty()
        && live.containers.omissions.iter().all(|omitted| {
            machines
                .iter()
                .any(|observed| observed.machine.id == *omitted && observed.unarrived())
        });
    let services: Vec<ServiceObservation> = live
        .services()
        .into_iter()
        .filter(|service| service.identity.namespace == *namespace)
        .collect();
    if complete && away.is_empty() {
        for (name, runtime) in &check.services.deployed {
            if !services
                .iter()
                .any(|service| service.identity.name == *runtime && !service.containers.is_empty())
            {
                check.attention.push(no_copies(
                    QualifiedService {
                        namespace: namespace.clone(),
                        name: name.clone(),
                    },
                    check.services.deploy_hint(name, &next),
                ));
            }
        }
    }
    for service in services {
        let stopped = check.stopped_for_deploy(&service, &away, &handed, &next);
        let left = check.left_pending(&service, &away, &next);
        check.attention.extend(stopped);
        if let Some(short) = check.not_serving(service, &away, complete, now, &next) {
            check.attention.push(short);
        }
        check.attention.extend(left);
    }
    let judged = |judge: fn(&RpcError) -> bool| -> Vec<MachineId> {
        (live.containers.failures.iter())
            .filter(|failure| judge(&failure.error) && unanswered.contains(&failure.machine_id))
            .map(|failure| failure.machine_id)
            .collect()
    };
    let docker = judged(RpcError::is_docker_down);
    let unlinked: Vec<MachineId> = (crate::deploy::dead_links(&machines, None).into_iter())
        .map(|link| link.machine)
        .collect();
    let daemon: Vec<MachineId> = (judged(RpcError::undialed).into_iter())
        .filter(|machine| !unlinked.contains(machine))
        .collect();
    let silent: Vec<MachineId> = (unanswered.iter())
        .filter(|machine| !docker.contains(machine) && !daemon.contains(machine))
        .copied()
        .collect();
    if !docker.is_empty() {
        check.unseen.push(Unseen::DockerDown(docker));
    }
    if !daemon.is_empty() {
        check.unseen.push(Unseen::DaemonSilent(daemon));
    }
    if !silent.is_empty() {
        check.unseen.push(Unseen::Unanswered(silent));
    }
    let mut unconfirmed = BTreeSet::new();
    let mut confirmed = BTreeMap::new();
    for (machine, read) in routed {
        if away.contains(&machine) || unanswered.contains(&machine) {
            continue;
        }
        match read {
            Ok(RoutedAddresses {
                routes: Some(routes),
            }) => {
                confirmed.insert(machine, routes);
            }
            // An older Server lacks the check, and status claims nothing for it.
            Err(error) if error.code == RpcErrorCode::Unsupported => {}
            Ok(RoutedAddresses { routes: None }) | Err(_) => {
                unconfirmed.insert(machine);
            }
        }
    }
    let routed = confirmed;
    if !unconfirmed.is_empty() {
        check.unseen.push(Unseen::Unconfirmed(unconfirmed));
    }
    let mut unreported = BTreeSet::new();
    let mut unread = ServicesByFact(Vec::new());
    let mut unjudged = ServicesByFact(Vec::new());
    let mut down_to_reader = ServicesByFact(Vec::new());
    for (service, read) in reads {
        let unchecked: BTreeSet<MachineId> = match &read {
            Ok(read) => away.union(&read.down).copied().collect(),
            Err(_) => away.clone(),
        };
        let subnets: Vec<(Ipv4Net, bool)> = machines
            .iter()
            .map(|observed| {
                let id = &observed.machine.id;
                (
                    observed.machine.subnet.into(),
                    !unchecked.contains(id) && !unanswered.contains(id),
                )
            })
            .collect();
        for (machine, addresses) in stale_addresses(&service, &routed, &unchecked, &subnets) {
            let attention =
                stale_address(service.identity.clone(), check.name(&machine), addresses);
            check.attention.push(attention);
        }
        let read = match read {
            Ok(read) => read,
            Err(error) => {
                unread.add(error, service.identity);
                continue;
            }
        };
        let serving_copies = serving_containers(&service.containers);
        let public: Vec<&ContainerObservation> = serving_copies
            .iter()
            .map(|serving| serving.as_observation())
            .filter(|copy| copy.resolved_spec.publishes_hostname())
            .collect();
        let no_public_in = public.is_empty();
        let up_copies: Vec<(MachineId, ContainerId)> = public
            .into_iter()
            .filter(|copy| !away.contains(&copy.machine_id))
            .map(|copy| (copy.machine_id, copy.container_id))
            .collect();
        let retired: BTreeSet<ContainerId> = service
            .containers
            .iter()
            .map(ServiceContainer::as_observation)
            .filter(|copy| {
                matches!(copy.rotation(), CopyRotation::Out | CopyRotation::Held(_))
                    && copy.resolved_spec.publishes_hostname()
                    && !away.contains(&copy.machine_id)
                    && !read.down.contains(&copy.machine_id)
            })
            .map(|copy| copy.container_id)
            .collect();
        let hostname_removed = no_public_in && !retired.is_empty();
        if up_copies.is_empty() && !hostname_removed {
            continue;
        }
        let (reader_down, missing): (BTreeSet<MachineId>, BTreeSet<MachineId>) = machines
            .iter()
            .map(|observed| observed.machine.id)
            .filter(|machine| {
                !away.contains(machine)
                    && (read.down.contains(machine) || !read.routes.contains_key(machine))
            })
            .partition(|machine| read.down.contains(machine));
        if !reader_down.is_empty() {
            down_to_reader.add(reader_down, service.identity.clone());
        }
        if !read.complete || !missing.is_empty() {
            unjudged.add(read.complete.then_some(missing), service.identity.clone());
        }
        let serving: BTreeSet<ContainerId> = up_copies
            .into_iter()
            .filter(|(machine, _)| !read.down.contains(machine))
            .map(|(_, container)| container)
            .collect();
        if serving.is_empty() && !hostname_removed {
            continue;
        }
        let mut waiting = Vec::new();
        for unacked in read
            .unacked(|routed| routes_all(routed, &serving) && routes_none(routed, &retired))
            .filter(|unacked| !away.contains(&unacked.machine()))
        {
            match unacked {
                Unacked::Stale(machine) => waiting.push(check.name(&machine)),
                Unacked::Unanswered(machine) => {
                    unreported.insert(machine);
                }
            }
        }
        if !waiting.is_empty() {
            let attention = if serving.is_empty() {
                still_routes_old(service.identity, waiting)
            } else {
                not_picked_up(service.identity, waiting)
            };
            check.attention.push(attention);
        }
    }
    if !unreported.is_empty() {
        check.unseen.push(Unseen::Unreported(unreported));
    }
    check.unseen.extend(
        unread
            .0
            .into_iter()
            .map(|(error, services)| Unseen::Unread { services, error }),
    );
    check.unseen.extend(
        unjudged
            .0
            .into_iter()
            .map(|(machines, services)| Unseen::Unjudged { services, machines }),
    );
    check.unseen.extend(
        down_to_reader
            .0
            .into_iter()
            .map(|(machines, services)| Unseen::DownToReader { services, machines }),
    );
    check
}

/// Addresses each live Server routes for this Service that no owner reports. A copy no
/// Machine lists counts only when every Machine whose subnet holds its address answered
/// and is up, since any of them could still report it. `subnets` pairs each Machine's
/// subnet with whether it answered and is up.
fn stale_addresses(
    service: &ServiceObservation,
    routed: &BTreeMap<
        MachineId,
        BTreeMap<QualifiedService, BTreeMap<ContainerId, ContainerAddress>>,
    >,
    away: &BTreeSet<MachineId>,
    subnets: &[(Ipv4Net, bool)],
) -> BTreeMap<MachineId, BTreeSet<ContainerAddress>> {
    let reported: BTreeMap<ContainerId, ContainerAddress> = serving_containers(&service.containers)
        .iter()
        .filter(|serving| !away.contains(&serving.as_observation().machine_id))
        .map(|serving| (serving.as_observation().container_id, serving.address()))
        .collect();
    let listed: BTreeSet<ContainerId> = service
        .containers
        .iter()
        .map(|copy| copy.as_observation().container_id)
        .collect();
    let owners_answered = |address: &ContainerAddress| {
        let mut holders = subnets
            .iter()
            .filter(|(subnet, _)| subnet.contains(&address.0))
            .peekable();
        holders.peek().is_some() && holders.all(|(_, answered)| *answered)
    };
    let removed = |copy: &ContainerId, address: &ContainerAddress| {
        !listed.contains(copy)
            && !reported.values().any(|reported| reported == address)
            && owners_answered(address)
    };
    routed
        .iter()
        .filter(|(machine, _)| !away.contains(machine))
        .filter_map(|(machine, routed)| {
            let stale: BTreeSet<ContainerAddress> = routed
                .get(&service.identity)?
                .iter()
                .filter(|(copy, address)| match reported.get(*copy) {
                    Some(reported) => reported != *address,
                    None => removed(copy, address),
                })
                .map(|(_, address)| *address)
                .collect();
            (!stale.is_empty()).then_some((*machine, stale))
        })
        .collect()
}

fn stale_address(
    service: QualifiedService,
    machine: String,
    addresses: BTreeSet<ContainerAddress>,
) -> Attention {
    let addresses: Vec<ContainerAddress> = addresses.into_iter().collect();
    let (copies, owners) = match addresses.as_slice() {
        [_] => ("a copy", "its owner does"),
        _ => ("copies", "their owners do"),
    };
    let listed = addresses
        .iter()
        .map(|address| address.0.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Attention::new(
        Some(Subject::StaleAddress {
            service,
            machine: machine.clone(),
            addresses,
        }),
        "routes_stale_address",
        format!(
            "{machine} routes {copies} to {listed}, which {owners} not report. Check its network."
        ),
    )
}

fn away_attention(observed: &MachineObservation, full: bool) -> Attention {
    let (reason, message) = if observed.unarrived() {
        (
            "machine_joining",
            format!(
                "Hasn't joined and may still be joining. Once that Server is deleted or won't join, \
                 take it out with `{}`.",
                crate::ui::pasteable(&crate::enrollment::output::forget_unarrived(
                    observed.machine.id
                ))
            ),
        )
    } else if observed.membership == MembershipObservation::Down
        && let Some(remedy) = full_remedy(observed, full)
    {
        return Attention::new(
            Some(Subject::DiskFull {
                machine: observed.machine.name.clone(),
            }),
            "disk_full",
            format!("Down. {remedy}"),
        );
    } else if observed.membership == MembershipObservation::Down {
        (
            "machine_down",
            "Down. Its copies serve again once it's back.".to_owned(),
        )
    } else {
        (
            "machine_unknown",
            "Unknown to the Server status asked. It may still be joining.".to_owned(),
        )
    };
    Attention::new(
        Some(Subject::Away {
            machine: observed.machine.name.clone(),
        }),
        reason,
        message,
    )
}

fn full_remedy(observed: &MachineObservation, full: bool) -> Option<&'static str> {
    if full {
        Some(crate::ui::FULL_DISK_REMEDY)
    } else if observed
        .machine
        .runtime
        .docker_disk()
        .is_some_and(|disk| disk.nearly_full)
    {
        Some(crate::ui::REPORTED_FULL_REMEDY)
    } else {
        None
    }
}

/// Status can't tell a global Service from a replicated one with no copy to read, so the
/// message also covers a global one whose placement no Server matches.
fn no_copies(service: QualifiedService, hint: String) -> Attention {
    Attention::new(
        Some(Subject::NoCopies { service }),
        "no_copies",
        "No copies running. For a global Service, no Server matches its placement.",
    )
    .next(hint)
}

fn not_picked_up(service: QualifiedService, machines: Vec<String>) -> Attention {
    let (have, its) = match machines.as_slice() {
        [_] => ("has", "its"),
        _ => ("have", "their"),
    };
    let message = format!(
        "{} {have} not picked up the new copies. Check {its} network.",
        machines.join(", ")
    );
    Attention::new(
        Some(Subject::NotPickedUp { service, machines }),
        "routes_not_acked",
        message,
    )
}

fn still_routes_old(service: QualifiedService, machines: Vec<String>) -> Attention {
    let (route, its) = match machines.as_slice() {
        [_] => ("routes", "its"),
        _ => ("route", "their"),
    };
    let message = format!(
        "{} still {route} the old copies. Check {its} network.",
        machines.join(", ")
    );
    Attention::new(
        Some(Subject::NotPickedUp { service, machines }),
        "routes_not_acked",
        message,
    )
}

fn service_names(services: &[QualifiedService]) -> String {
    services
        .iter()
        .map(|service| service.name.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// How long a running copy Docker's restart policy restarted has been up, while that is
/// under [`RESTART_SETTLE`] by `now`. A crash-looping copy reads running between its
/// crashes. `StartedAt` is on the copy's Machine's clock and `now` on this one, so skew
/// shifts the window: a start after `now` counts as settled rather than just restarted.
fn just_restarted(copy: &ContainerObservation, now: SystemTime) -> Option<(i64, Duration)> {
    if !copy.runtime.is_running() {
        return None;
    }
    let run = copy.run.as_ref().filter(|run| run.restart_count > 0)?;
    let started = SystemTime::UNIX_EPOCH
        + Duration::from_nanos(u64::try_from(run.started_at_unix_nanos).ok()?);
    let up = now.duration_since(started).ok()?;
    (up < RESTART_SETTLE).then_some((run.restart_count, up))
}

/// An Out copy still running stands in for a missing In copy only when every copy was
/// seen, so a partial list never names a copy as draining. Each Held copy cancels one Out
/// stand-in, never an In copy, so a restart beside a leftover Out copy raises no row. A
/// copy Docker just restarted does not count as serving.
fn shortfall<'service>(
    service: &'service ServiceObservation,
    away: &BTreeSet<MachineId>,
    complete: bool,
    now: SystemTime,
) -> Option<(usize, usize, Vec<&'service ContainerObservation>)> {
    let up: Vec<&ServiceContainer> = service
        .containers
        .iter()
        .filter(|copy| !away.contains(&copy.as_observation().machine_id))
        .collect();
    let serving: BTreeSet<ContainerId> = serving_containers(up.iter().copied())
        .iter()
        .map(ServingContainer::as_observation)
        .filter(|serving| just_restarted(serving, now).is_none())
        .map(|serving| serving.container_id)
        .collect();
    let held = up
        .iter()
        .filter(|copy| matches!(copy.as_observation().rotation(), CopyRotation::Held(_)))
        .count();
    let candidates: Vec<&ContainerObservation> = up
        .iter()
        .map(|copy| copy.as_observation())
        .filter(|copy| match copy.rotation() {
            CopyRotation::In => !copy.stopped,
            CopyRotation::Out => copy.runtime.is_running(),
            CopyRotation::Pending | CopyRotation::Held(_) => false,
        })
        .collect();
    let mode = candidates
        .iter()
        .max_by_key(|copy| (*copy.rotation() == CopyRotation::In, copy.recency_key()))?
        .resolved_spec
        .mode
        .clone();
    let replicated = matches!(mode, ServiceMode::Replicated { .. });
    let mut kept: Vec<&ContainerObservation> = candidates
        .into_iter()
        .filter(|copy| *copy.rotation() == CopyRotation::In || (complete && replicated))
        .collect();
    let kept_in = kept
        .iter()
        .filter(|copy| *copy.rotation() == CopyRotation::In)
        .count();
    let wanted = match mode {
        ServiceMode::Replicated { replicas } => usize::try_from(replicas.get())
            .unwrap_or(usize::MAX)
            .min(kept_in + (kept.len() - kept_in).saturating_sub(held)),
        ServiceMode::Global => kept_in,
    };
    if serving.len() >= wanted {
        return None;
    }
    kept.retain(|copy| !serving.contains(&copy.container_id));
    kept.sort_by_key(|copy| (copy.machine_id, copy.container_id));
    Some((serving.len(), wanted, kept))
}

impl Check {
    fn not_serving(
        &self,
        service: ServiceObservation,
        away: &BTreeSet<MachineId>,
        complete: bool,
        now: SystemTime,
        next: impl Fn(&[&str]) -> String,
    ) -> Option<Attention> {
        let (serving, wanted, kept) = shortfall(&service, away, complete, now)?;
        let (waiting, others): (Vec<&ContainerObservation>, Vec<&ContainerObservation>) =
            kept.iter().partition(|copy| {
                copy.runtime.at_rest()
                    && self.pool_missing.contains(&copy.machine_id)
                    && copy
                        .resolved_spec
                        .volume_graph()
                        .has_mounted_provisioned_volume()
            });
        let states: Vec<String> = others
            .iter()
            .map(|copy| {
                let words = match copy.rotation() {
                    CopyRotation::Out => "draining".to_owned(),
                    CopyRotation::In | CopyRotation::Pending | CopyRotation::Held(_) => {
                        match just_restarted(copy, now) {
                            Some((restarts, up)) => format!(
                                "restarted {restarts} {}, up {} s",
                                if restarts == 1 { "time" } else { "times" },
                                up.as_secs()
                            ),
                            None => super::service::process_state(copy),
                        }
                    }
                };
                format!("{} {words}", self.name(&copy.machine_id))
            })
            .collect();
        let name = service.identity.name.as_str();
        let hint = if others
            .iter()
            .any(|copy| *copy.rotation() == CopyRotation::In)
        {
            Some(next(&["logs", name]))
        } else if waiting.is_empty() {
            Some(next(&["deploy", name]))
        } else {
            None
        };
        let mut message = format!(
            "Serving {serving} of {wanted} {}.",
            if wanted == 1 { "copy" } else { "copies" },
        );
        if !states.is_empty() {
            message = format!("{message} {}.", states.join(", "));
        }
        if !waiting.is_empty() {
            message = format!(
                "{message} The storage pool on {} is missing; it starts again once the disk is back.",
                self.names(waiting.iter().map(|copy| &copy.machine_id)),
            );
        }
        let attention = Attention::new(
            Some(Subject::NotServing {
                service: service.identity.clone(),
                serving,
                wanted,
                copies: kept.into_iter().map(|copy| self.copy(copy)).collect(),
            }),
            "copies_not_serving",
            message,
        );
        Some(match hint {
            Some(hint) => attention.next(hint),
            None => attention,
        })
    }

    fn partial(&self) -> bool {
        self.away_may_hold_copies
            || self
                .unseen
                .iter()
                .any(|unseen| !matches!(unseen, Unseen::RollingOut(_)))
    }

    fn stopped_for_deploy(
        &self,
        service: &ServiceObservation,
        away: &BTreeSet<MachineId>,
        handed: &SuccessorByGiver,
        next: impl Fn(&[&str]) -> String,
    ) -> Option<Attention> {
        let copies = || {
            service
                .containers
                .iter()
                .map(ServiceContainer::as_observation)
        };
        let not_switched = Handoffs::not_switched(copies());
        let mut stopped: Vec<&ContainerObservation> = copies()
            .filter(|copy| !away.contains(&copy.machine_id) && not_switched.holds(copy))
            .collect();
        if stopped.is_empty() {
            return None;
        }
        stopped.sort_by_key(|copy| (copy.machine_id, copy.container_id));
        let name = self.services.authored_of(&service.identity.name);
        let silent_successor = stopped.iter().find_map(|copy| {
            let successor = handed.get(&(copy.machine_id, service.identity.clone()))?;
            let volume = (copy
                .resolved_spec
                .volume_graph()
                .mounted_provisioned_volumes())
            .find_map(|volume| volume.source.docker_volume_name())
            .and_then(|docker| self.volumes.get(docker))?;
            away.contains(successor)
                .then_some((copy.machine_id, *successor, volume))
        });
        let (hint, message) = match silent_successor {
            Some((from, to, volume)) => {
                let (from, to) = (self.name(&from), self.name(&to));
                let hint = next(&["volume", "start-anyway", volume.as_str(), "--on", &from]);
                let message = format!(
                    "It was handed to {to}, which isn't answering, so Ployz can't tell if it runs there. Deploy again once {to} answers, or run `{}` to start it on {from} now.",
                    crate::ui::pasteable(&hint)
                );
                (hint, message)
            }
            None => {
                let hint = next(&["service", "start", name.as_str()]);
                let machines = stopped
                    .iter()
                    .map(|copy| copy.machine_id)
                    .collect::<BTreeSet<_>>();
                let message = format!(
                    "A deploy is replacing it on {}, or stopped partway there. If no deploy is running, run `{}` to bring the old version back.",
                    self.names(&machines),
                    crate::ui::pasteable(&hint)
                );
                (hint, message)
            }
        };
        Some(
            Attention::new(
                Some(Subject::StoppedForDeploy {
                    service: service.identity.clone(),
                    copies: stopped.into_iter().map(|copy| self.copy(copy)).collect(),
                }),
                "stopped_for_deploy",
                message,
            )
            .next(hint),
        )
    }

    /// Outside a rollout, a Pending copy is one no deploy brought In: a deploy whose reply was
    /// lost or whose cleanup failed left it, or a Move of a stopped Service started it. It
    /// takes no traffic, and the next deploy of its Service settles it.
    fn left_pending(
        &self,
        service: &ServiceObservation,
        away: &BTreeSet<MachineId>,
        next: impl Fn(&[&str]) -> String,
    ) -> Option<Attention> {
        let handoffs = Handoffs::of(
            service
                .containers
                .iter()
                .map(ServiceContainer::as_observation),
        );
        let mut left: Vec<&ContainerObservation> = service
            .containers
            .iter()
            .map(ServiceContainer::as_observation)
            .filter(|copy| {
                copy.rotation == Some(CopyRotation::Pending)
                    && !away.contains(&copy.machine_id)
                    && !handoffs.awaits_restore(copy)
            })
            .collect();
        if left.is_empty() {
            return None;
        }
        left.sort_by_key(|copy| (copy.machine_id, copy.container_id));
        let states: Vec<String> = left
            .iter()
            .map(|copy| {
                format!(
                    "{} {}",
                    self.name(&copy.machine_id),
                    super::service::process_state(copy)
                )
            })
            .collect();
        let (copies, take) = match left.len() {
            1 => ("copy", "takes"),
            _ => ("copies", "take"),
        };
        let name = self.services.authored_of(&service.identity.name);
        let hint = self.services.deploy_hint(name, next);
        let message = format!(
            "{} {copies} no deploy brought into routing {take} no traffic. {}.",
            left.len(),
            states.join(", ")
        );
        Some(
            Attention::new(
                Some(Subject::LeftPending {
                    service: service.identity.clone(),
                    copies: left.into_iter().map(|copy| self.copy(copy)).collect(),
                }),
                "copies_left_pending",
                message,
            )
            .next(hint),
        )
    }

    fn copy(&self, copy: &ContainerObservation) -> NotServingCopy {
        NotServingCopy {
            machine: self.name(&copy.machine_id),
            container: copy.container_id,
            rotation: copy.rotation().clone(),
            runtime: copy.runtime.clone(),
            run: copy.run.clone(),
        }
    }

    fn name(&self, machine: &MachineId) -> String {
        self.names
            .get(machine)
            .map_or_else(|| machine.to_string(), ToString::to_string)
    }

    fn names<'machine>(&self, machines: impl IntoIterator<Item = &'machine MachineId>) -> String {
        machines
            .into_iter()
            .map(|machine| self.name(machine))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn warn(&self) {
        for unseen in &self.unseen {
            match unseen {
                Unseen::RollingOut(deployment) => crate::ui::warn(format!(
                    "Not checking which copies serve or which Servers picked up the new copies while deployment {deployment} is in progress."
                )),
                Unseen::Unlisted(error) => crate::ui::warn_cause(UNCHECKED, error),
                Unseen::Unanswered(machines) => crate::ui::warn(format!(
                    "{} did not answer, so status may miss copies that do not serve and Servers that have not picked up the new copies.",
                    self.names(machines)
                )),
                Unseen::DockerDown(machines) => crate::ui::warn(format!(
                    "Docker isn't running on {}, so status may miss copies that do not serve. Start it there with {}.",
                    self.names(machines),
                    ployz_core::START_DOCKER
                )),
                Unseen::DaemonSilent(machines) => crate::ui::warn(format!(
                    "{} is up, but its ployzd isn't answering, so status may miss copies that do not serve. If ployzd stopped, start it there with {}.",
                    self.names(machines),
                    ployz_core::START_PLOYZD
                )),
                Unseen::Unreported(machines) => {
                    let (has, it, routes) = match machines.len() {
                        1 => ("has", "it", "routes"),
                        _ => ("have", "they", "route"),
                    };
                    crate::ui::warn(format!(
                        "{} {has} not reported which copies {it} {routes}.",
                        self.names(machines)
                    ));
                }
                Unseen::Unconfirmed(machines) => {
                    let (has, its, proxy, it) = match machines.len() {
                        1 => ("has", "its", "proxy serves", "it"),
                        _ => ("have", "their", "proxies serve", "them"),
                    };
                    crate::ui::warn(format!(
                        "{} {has} not confirmed what {its} {proxy}, so status is not checking {it} for stale addresses.",
                        self.names(machines)
                    ));
                }
                Unseen::Unread { services, error } => crate::ui::warn_cause(
                    format_args!(
                        "Could not check which Servers picked up the new copies of {}",
                        service_names(services)
                    ),
                    error,
                ),
                Unseen::Unjudged { services, machines } => crate::ui::warn(format!(
                    "Could not check whether {} picked up the new copies of {}.",
                    machines.as_ref().map_or_else(
                        || "every Server".to_owned(),
                        |machines| self.names(machines)
                    ),
                    service_names(services)
                )),
                Unseen::DownToReader { services, machines } => {
                    let (it, routes, its) = match machines.len() {
                        1 => ("it", "routes", "its"),
                        _ => ("they", "route", "their"),
                    };
                    crate::ui::warn(format!(
                        "The Server status asked sees {} Down, so status is not checking what {it} {routes} or who routes {its} copies of {}.",
                        self.names(machines),
                        service_names(services)
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "status_servers_tests.rs"]
mod tests;
