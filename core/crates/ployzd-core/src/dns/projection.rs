//! The answers Internal DNS gives: a projection of one publication and the plan
//! for each query against it.

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr},
    sync::{
        Arc, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use hickory_server::proto::{
    op::ResponseCode,
    rr::{Name, RData, Record, RecordType, rdata::A},
};
use ipnet::Ipv4Net;
use ployz_core::{ClusterName, Namespace, QualifiedService, ServiceId};
use tokio::sync::watch;

use super::{
    publication::{Binding, Publication, Table},
    query::{InternalQuery, MachineServiceTarget, Query, parse},
};

/// How long a caller-relative query from an unknown bridge address waits for a
/// projection that names its caller. A container asks as soon as it starts, before
/// its own observation reaches DNS (#3379); a resolver retries after 5 s.
pub(super) const CALLER_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq)]
pub(super) enum ResponsePlan {
    Forward,
    Internal {
        code: ResponseCode,
        answers: Vec<Record>,
    },
    /// A caller-relative name from a bridge address no projection has named yet.
    UnknownCaller,
}

pub(super) struct Projection {
    service_ids: HashMap<ServiceId, Vec<Ipv4Addr>>,
    identities: HashMap<QualifiedService, ServiceAddresses>,
    machine_identities: HashMap<MachineServiceTarget, Vec<Ipv4Addr>>,
    caller_namespaces: HashMap<Ipv4Addr, Namespace>,
    cluster: Option<ClusterName>,
}

#[derive(Default)]
struct ServiceAddresses {
    eligible: Vec<Ipv4Addr>,
    next: AtomicUsize,
}

impl ServiceAddresses {
    fn rotated(&self) -> Vec<Ipv4Addr> {
        let mut addresses = self.eligible.clone();
        if !addresses.is_empty() {
            let offset = self.next.fetch_add(1, Ordering::Relaxed) % addresses.len();
            addresses.rotate_left(offset);
        }
        addresses
    }
}

impl Projection {
    pub(super) fn of(table: &Table) -> Self {
        let machine_identities = table
            .machines
            .iter()
            .flat_map(|(machine_id, services)| {
                services.iter().map(|(identity, addresses)| {
                    (
                        MachineServiceTarget {
                            machine_id: *machine_id,
                            identity: identity.clone(),
                        },
                        addresses.clone(),
                    )
                })
            })
            .collect();
        Self {
            service_ids: table.service_ids.clone().into_iter().collect(),
            identities: table
                .services
                .iter()
                .map(|(identity, eligible)| {
                    (
                        identity.clone(),
                        ServiceAddresses {
                            eligible: eligible.clone(),
                            next: AtomicUsize::new(0),
                        },
                    )
                })
                .collect(),
            machine_identities,
            caller_namespaces: table.callers.clone().into_iter().collect(),
            cluster: table.cluster.clone(),
        }
    }

    pub(super) fn plan(
        &self,
        name: &Name,
        record_type: RecordType,
        local_subnet: Ipv4Net,
        source: IpAddr,
    ) -> ResponsePlan {
        match parse(name, self.cluster.as_ref()) {
            Query::Forward => ResponsePlan::Forward,
            Query::NxDomain => ResponsePlan::Internal {
                code: ResponseCode::NXDomain,
                answers: Vec::new(),
            },
            Query::Internal(query) => {
                self.plan_internal(name, record_type, local_subnet, query, source)
            }
        }
    }

    fn plan_internal(
        &self,
        name: &Name,
        record_type: RecordType,
        local_subnet: Ipv4Net,
        query: InternalQuery,
        source: IpAddr,
    ) -> ResponsePlan {
        if record_type != RecordType::A {
            return ResponsePlan::Internal {
                code: ResponseCode::NoError,
                answers: Vec::new(),
            };
        }
        let (mut addresses, nearest) = match query {
            InternalQuery::Empty | InternalQuery::Regional => (Vec::new(), false),
            InternalQuery::Service(identity) => (
                self.identities
                    .get(&identity)
                    .map(ServiceAddresses::rotated)
                    .unwrap_or_default(),
                false,
            ),
            InternalQuery::CallerService(service) => match self.caller_namespace(source) {
                Some(namespace) => (
                    self.identities
                        .get(&QualifiedService::new(namespace.clone(), service))
                        .map(ServiceAddresses::rotated)
                        .unwrap_or_default(),
                    false,
                ),
                None if may_be_projected(local_subnet, source) => {
                    return ResponsePlan::UnknownCaller;
                }
                None => (Vec::new(), false),
            },
            InternalQuery::Nearest(identity) => (
                self.identities
                    .get(&identity)
                    .map(|addresses| addresses.eligible.clone())
                    .unwrap_or_default(),
                true,
            ),
            InternalQuery::ServiceId(id) => (
                self.service_ids.get(&id).cloned().unwrap_or_default(),
                false,
            ),
            InternalQuery::Machine(target) => (
                self.machine_identities
                    .get(&target)
                    .cloned()
                    .unwrap_or_default(),
                false,
            ),
        };
        if nearest {
            addresses.sort_by_key(|address| !local_subnet.contains(address));
        }
        if addresses.is_empty() {
            return ResponsePlan::Internal {
                code: ResponseCode::NXDomain,
                answers: Vec::new(),
            };
        }
        let answers = addresses
            .into_iter()
            .map(|address| Record::from_rdata(name.clone(), 0, RData::A(A(address))))
            .collect();
        ResponsePlan::Internal {
            code: ResponseCode::NoError,
            answers,
        }
    }

    fn caller_namespace(&self, source: IpAddr) -> Option<&Namespace> {
        let IpAddr::V4(address) = source else {
            return None;
        };
        self.caller_namespaces.get(&address)
    }
}

/// Whether `source` is a container address on this Machine's bridge, which a later
/// projection may name. The gateway is the host itself and never is.
fn may_be_projected(local_subnet: Ipv4Net, source: IpAddr) -> bool {
    let IpAddr::V4(address) = source else {
        return false;
    };
    let gateway = Ipv4Addr::from(u32::from(local_subnet.network()) + 1);
    local_subnet.contains(&address) && address != gateway
}

/// The answers one helper serves: nothing until it loads a publication, then the
/// newest one it admitted.
#[derive(Clone)]
pub(super) struct Answers(Arc<Shared>);

struct Shared {
    loaded: RwLock<Option<Loaded>>,
    replaced: watch::Sender<()>,
    local_subnet: Ipv4Net,
}

struct Loaded {
    binding: Binding,
    generation: u64,
    projection: Projection,
}

impl Answers {
    pub(super) fn unloaded(local_subnet: Ipv4Net) -> Self {
        Self(Arc::new(Shared {
            loaded: RwLock::new(None),
            replaced: watch::Sender::new(()),
            local_subnet,
        }))
    }

    /// Serve `publication` in place of everything served before.
    pub(super) fn install(&self, publication: &Publication) -> io::Result<()> {
        let loaded = Loaded {
            binding: publication.binding,
            generation: publication.generation,
            projection: Projection::of(&publication.table),
        };
        *self
            .0
            .loaded
            .write()
            .map_err(|_| io::Error::other("DNS answers lock poisoned"))? = Some(loaded);
        self.0.replaced.send_replace(());
        Ok(())
    }

    /// The installation and generation served, `None` before the first load.
    pub(super) fn served(&self) -> Option<(Binding, u64)> {
        self.0
            .loaded
            .read()
            .ok()?
            .as_ref()
            .map(|loaded| (loaded.binding, loaded.generation))
    }

    /// Plans an answer, holding a query from a caller not yet projected until a
    /// projection names it or [`CALLER_WAIT`] passes.
    pub(super) async fn settled_plan(
        &self,
        name: &Name,
        query_type: RecordType,
        caller: IpAddr,
    ) -> ResponsePlan {
        let mut replaced = self.0.replaced.subscribe();
        let deadline = tokio::time::Instant::now() + CALLER_WAIT;
        loop {
            let plan = self.plan(name, query_type, caller);
            if plan != ResponsePlan::UnknownCaller {
                return plan;
            }
            if !matches!(
                tokio::time::timeout_at(deadline, replaced.changed()).await,
                Ok(Ok(()))
            ) {
                return ResponsePlan::UnknownCaller;
            }
        }
    }

    fn plan(&self, name: &Name, query_type: RecordType, caller: IpAddr) -> ResponsePlan {
        let server_failure = ResponsePlan::Internal {
            code: ResponseCode::ServFail,
            answers: Vec::new(),
        };
        let Ok(loaded) = self.0.loaded.read() else {
            return server_failure;
        };
        match loaded.as_ref() {
            Some(loaded) => loaded
                .projection
                .plan(name, query_type, self.0.local_subnet, caller),
            // No trusted input yet: an internal name is unknown, never absent.
            None => match parse(name, None) {
                Query::Forward => ResponsePlan::Forward,
                Query::Internal(_) | Query::NxDomain => server_failure,
            },
        }
    }
}
