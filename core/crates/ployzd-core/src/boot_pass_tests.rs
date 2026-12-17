use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroU32,
    sync::{Arc, Mutex},
    time::Duration,
};

use ployz_core::{
    AdvertisedEndpoint, ContainerAddress, ContainerId, ContainerKind, ContainerLocator,
    ContainerNow, ContainerObservation, ContainerRuntimeObservation, ContainerWant, CopyRotation,
    EnsuredContainer, Gen, HealthObservation, Machine, MachineId, MachineName, MachineRuntime,
    Namespace, PullPolicy, QualifiedService, ResolvedServiceSpec, Routed, ServiceMode, UpdateOrder,
    WireGuardPublicKey,
};
use ployz_decide::caddy_load::RouteEvidence;
use serde_json::json;
use tokio::{sync::watch, time::Instant};

use super::{Answers, BOOT_PASS_WAIT, BootHost, Observed, SETTLE, Unready};
use crate::{
    live_routes::{Heard, Question},
    machine::LocalMachineError,
    owners::ViewedMachines,
    route_acks::{Membership, required_ackers},
};

fn machine(name: &str, octet: u8) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::random(),
        name: MachineName::parse(name).unwrap(),
        subnet: format!("10.210.{octet}.0/24").parse().unwrap(),
        public_key: WireGuardPublicKey([octet; 32]),
        waypost_key: ployz_core::WaypostPublicKey([octet; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint(
            format!("192.0.2.{octet}:51820").parse().unwrap(),
        )],
        runtime: MachineRuntime::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

fn api() -> QualifiedService {
    QualifiedService::parse("app/api").unwrap()
}

fn copy(suffix: u8, machine: &Machine, r#gen: u64) -> ContainerObservation {
    let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
        "service_id": "a".repeat(32),
        "name": "api",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "example.test/image", "pull_policy": "missing" },
        "ports": [{ "mode": "ingress", "hostname": "api.example.com", "load_balancer_port": 443,
                    "container_port": 80, "http_protocol": "http" }],
    }))
    .unwrap();
    ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: Some(CopyRotation::In),
        r#gen: Some(Gen::new(r#gen)),
        container_id: ContainerId::parse(format!("{suffix:x}").repeat(64)).unwrap(),
        display_name: format!("api-{suffix}"),
        created_at_unix_nanos: 0,
        machine_id: machine.id,
        namespace: Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec,
        address: Some(ContainerAddress([10, 210, suffix, 2].into())),
        labels: BTreeMap::new(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

type Routes = BTreeMap<MachineId, BTreeSet<ContainerId>>;

fn routes(routing: &[(&Machine, &[&ContainerObservation])]) -> Routes {
    routing
        .iter()
        .map(|(machine, copies)| {
            let containers = copies.iter().map(|copy| copy.container_id).collect();
            (machine.id, containers)
        })
        .collect()
}

#[derive(Clone)]
struct View {
    observed: Observed,
    routes: Routes,
    /// Owners whose Containers stop answering once this view is read.
    gone: BTreeSet<ContainerId>,
}

fn observed(machines: &[&Machine], containers: Vec<ContainerObservation>, routes: Routes) -> View {
    let membership = required_ackers(&ViewedMachines::new(
        machines.iter().map(|machine| (*machine).clone()).collect(),
        Vec::new(),
    ));
    View {
        observed: Observed {
            containers,
            membership,
            record: 0,
        },
        routes,
        gone: BTreeSet::new(),
    }
}

fn out(copy: &ContainerObservation) -> ContainerWant {
    ContainerWant::Out {
        container: ContainerLocator::Id(copy.container_id),
        allow_empty: false,
        expect: Some(CopyRotation::In),
    }
}

/// A powered-off Machine back with gen 1 In, while a peer serves gen 2 and a
/// second peer runs only a proxy.
struct Cluster {
    local: Machine,
    peer: Machine,
    proxy: Machine,
    old: ContainerObservation,
    new: ContainerObservation,
}

impl Cluster {
    fn new() -> Self {
        let (local, peer, proxy) = (machine("local", 1), machine("peer", 2), machine("proxy", 3));
        let old = copy(1, &local, 1);
        let new = newer_image(copy(2, &peer, 2));
        Self {
            local,
            peer,
            proxy,
            old,
            new,
        }
    }

    fn acked_everywhere(&self) -> View {
        observed(
            &[&self.local, &self.peer, &self.proxy],
            vec![self.old.clone(), self.new.clone()],
            routes(&[
                (&self.local, &[&self.new]),
                (&self.peer, &[&self.new]),
                (&self.proxy, &[&self.new]),
            ]),
        )
    }
}

#[derive(Clone)]
struct FakeHost {
    own: BTreeMap<QualifiedService, BTreeSet<ContainerId>>,
    local: MachineId,
    /// What each sweep reads; the last one repeats.
    observed: Arc<Mutex<VecDeque<Result<View, Unready>>>>,
    routes: Arc<Mutex<Routes>>,
    silent: Arc<Mutex<BTreeMap<MachineId, usize>>>,
    /// What each owner answers for its Containers; a Container missing here gets no answer.
    answers: BTreeMap<ContainerId, ContainerObservation>,
    /// How many more times each Container's owner fails to answer before it does.
    refusals: Arc<Mutex<BTreeMap<ContainerId, usize>>>,
    wants: Arc<Mutex<Vec<ContainerWant>>>,
}

impl FakeHost {
    fn new(local: &Machine, view: View) -> Self {
        let answers = view
            .observed
            .containers
            .iter()
            .map(|copy| (copy.container_id, copy.clone()))
            .collect();
        Self {
            local: local.id,
            own: BTreeMap::new(),
            routes: Arc::new(Mutex::new(view.routes.clone())),
            observed: Arc::new(Mutex::new(VecDeque::from([Ok(view)]))),
            silent: Arc::default(),
            answers,
            refusals: Arc::default(),
            wants: Arc::default(),
        }
    }

    fn wants(&self) -> Vec<ContainerWant> {
        self.wants.lock().unwrap().clone()
    }
}

impl BootHost for FakeHost {
    fn machine_id(&self) -> MachineId {
        self.local
    }

    async fn observe(&self) -> Result<Observed, Unready> {
        let mut views = self.observed.lock().unwrap();
        let view = if views.len() > 1 {
            views.pop_front()
        } else {
            views.front().cloned()
        }
        .expect("a current view")?;
        *self.routes.lock().unwrap() = view.routes;
        let mut refusals = self.refusals.lock().unwrap();
        refusals.extend(
            view.gone
                .into_iter()
                .map(|container| (container, usize::MAX)),
        );
        Ok(view.observed)
    }

    async fn routes(&self, membership: &Membership, asked: Question) -> Answers {
        let routes = self.routes.lock().unwrap().clone();
        let mut silent = self.silent.lock().unwrap();
        let answering = membership
            .addresses
            .keys()
            .filter(|proxy| **proxy != self.local)
            .filter(|proxy| match silent.get_mut(proxy) {
                Some(left) if *left > 0 => {
                    *left -= 1;
                    false
                }
                _ => true,
            })
            .copied()
            .collect::<Vec<_>>();
        asked
            .iter()
            .map(|(service, asked)| {
                let mut answers: BTreeMap<_, _> = answering
                    .iter()
                    .map(|proxy| {
                        let routed = routes
                            .get(proxy)
                            .into_iter()
                            .flatten()
                            .filter(|copy| *service == api() && asked.names(copy))
                            .map(|copy| (*copy, Routed::In))
                            .collect();
                        (
                            *proxy,
                            Heard::Answered(BTreeMap::from([(service.clone(), routed)])),
                        )
                    })
                    .collect();
                let question = BTreeMap::from([(service.clone(), asked.clone())]);
                answers.insert(
                    self.local,
                    Heard::of(RouteEvidence::settled(&self.own).answer(&question)),
                );
                (service.clone(), answers)
            })
            .collect()
    }

    async fn inspect(
        &self,
        machine: MachineId,
        container: ContainerId,
    ) -> Option<ContainerObservation> {
        if let Some(left) = self.refusals.lock().unwrap().get_mut(&container)
            && *left > 0
        {
            *left -= 1;
            return None;
        }
        self.answers
            .get(&container)
            .filter(|copy| copy.machine_id == machine)
            .cloned()
    }

    async fn ensure(&self, want: ContainerWant) -> Result<EnsuredContainer, LocalMachineError> {
        let ContainerWant::Out { container, .. } = &want else {
            panic!("the boot pass only sets Out: {want:?}");
        };
        let now = ContainerNow::Absent {
            of: container.clone(),
        };
        self.wants.lock().unwrap().push(want);
        Ok(EnsuredContainer::Ensured {
            now,
            health: None,
            verified: None,
            rotation_written: false,
        })
    }
}

fn own_acks(local: &Machine, view: &View) -> BTreeMap<QualifiedService, BTreeSet<ContainerId>> {
    view.routes
        .get(&local.id)
        .map(|containers| BTreeMap::from([(api(), containers.clone())]))
        .unwrap_or_default()
}

fn synced() -> watch::Receiver<bool> {
    watch::channel(true).1
}

async fn run(
    mut host: FakeHost,
    synced: watch::Receiver<bool>,
    own: BTreeMap<QualifiedService, BTreeSet<ContainerId>>,
) {
    host.own = own;
    super::run_pass(host, synced).await;
}

async fn pass(local: &Machine, observed: View) -> Vec<ContainerWant> {
    let own = own_acks(local, &observed);
    let host = FakeHost::new(local, observed);
    run(host.clone(), synced(), own).await;
    host.wants()
}

#[test]
fn no_cleanup_without_both_self_and_a_peer() {
    let cluster = Cluster::new();
    let local = cluster.local.id;
    assert!(!super::has_peer(&[], local));
    assert!(!super::has_peer(std::slice::from_ref(&cluster.peer), local));
    assert!(!super::has_peer(
        std::slice::from_ref(&cluster.local),
        local
    ));
    assert!(super::has_peer(&[cluster.local, cluster.peer], local));
}

#[tokio::test(start_paused = true)]
async fn higher_gen_acked_everywhere() {
    let cluster = Cluster::new();

    let wants = pass(&cluster.local, cluster.acked_everywhere()).await;

    assert_eq!(wants, vec![out(&cluster.old)]);
}

#[tokio::test(start_paused = true)]
async fn higher_gen_missing_one_ack() {
    let cluster = Cluster::new();
    let observed = observed(
        &[&cluster.local, &cluster.peer, &cluster.proxy],
        vec![cluster.old.clone(), cluster.new.clone()],
        routes(&[
            (&cluster.local, &[&cluster.new]),
            (&cluster.peer, &[&cluster.new]),
            (&cluster.proxy, &[&cluster.old]),
        ]),
    );

    assert!(pass(&cluster.local, observed).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_unpublished_service_retires_its_superseded_copy_without_acks() {
    let cluster = Cluster::new();
    let unpublished = |copy: &ContainerObservation| respec(copy.clone(), |spec| spec.ports.clear());
    let observed = observed(
        &[&cluster.local, &cluster.peer, &cluster.proxy],
        vec![unpublished(&cluster.old), unpublished(&cluster.new)],
        BTreeMap::new(),
    );

    assert_eq!(
        pass(&cluster.local, observed).await,
        vec![out(&cluster.old)]
    );
}

fn newer_image(mut copy: ContainerObservation) -> ContainerObservation {
    copy.try_update(|parts| parts.resolved_spec.container.image = "example.test/image:2".into())
        .unwrap();
    copy
}

fn respec(
    mut copy: ContainerObservation,
    edit: impl FnOnce(&mut ResolvedServiceSpec),
) -> ContainerObservation {
    copy.try_update(|parts| edit(&mut parts.resolved_spec))
        .unwrap();
    copy
}

fn replicas(copy: ContainerObservation, replicas: u32) -> ContainerObservation {
    respec(copy, |spec| {
        spec.mode = ServiceMode::Replicated {
            replicas: NonZeroU32::new(replicas).unwrap(),
        };
    })
}

fn memory(copy: ContainerObservation, bytes: i64) -> ContainerObservation {
    respec(copy, |spec| {
        spec.container.resources.memory_bytes = Some(bytes.try_into().unwrap());
    })
}

fn greeting(copy: ContainerObservation, value: &str) -> ContainerObservation {
    respec(copy, |spec| {
        spec.container
            .environment
            .insert("GREETING".into(), value.into());
    })
}

/// Inventory omits environment values.
fn row(copy: &ContainerObservation) -> ContainerObservation {
    respec(copy.clone(), |spec| spec.container.environment.clear())
}

/// `local` judging `copies`, each routed by every proxy. The inventory is redacted, and
/// `answer` turns each full copy into what its owner answers.
fn host_for(
    cluster: &Cluster,
    local: &Machine,
    copies: &[&ContainerObservation],
    answer: impl Fn(ContainerObservation) -> Option<ContainerObservation>,
) -> (FakeHost, BTreeMap<QualifiedService, BTreeSet<ContainerId>>) {
    let observed = observed(
        &[&cluster.local, &cluster.peer, &cluster.proxy],
        copies.iter().map(|copy| row(copy)).collect(),
        routes(&[
            (&cluster.local, copies),
            (&cluster.peer, copies),
            (&cluster.proxy, copies),
        ]),
    );
    let own = own_acks(local, &observed);
    let answers = copies
        .iter()
        .filter_map(|copy| Some((copy.container_id, answer((*copy).clone())?)))
        .collect();
    let host = FakeHost {
        answers,
        ..FakeHost::new(local, observed)
    };
    (host, own)
}

/// The Outs a pass on `host` sends.
async fn outs(
    (host, own): (FakeHost, BTreeMap<QualifiedService, BTreeSet<ContainerId>>),
) -> Vec<ContainerWant> {
    run(host.clone(), synced(), own).await;
    host.wants()
}

/// The local copy beside its siblings, as [`host_for`] has them. True when the
/// pass sets the local copy Out.
async fn set_out_beside(
    cluster: &Cluster,
    older: ContainerObservation,
    newer: Vec<ContainerObservation>,
    answer: impl Fn(ContainerObservation) -> Option<ContainerObservation>,
) -> bool {
    let all = std::iter::once(&older).chain(&newer).collect::<Vec<_>>();
    match outs(host_for(cluster, &cluster.local, &all, answer))
        .await
        .as_slice()
    {
        [] => false,
        [want] if *want == out(&older) => true,
        other => panic!("unexpected wants {other:?}"),
    }
}

/// The local gen-1 copy beside a peer's gen-2 copy, each as `older` and `newer`
/// make it, and every owner answers.
async fn replaced_by(
    older: impl FnOnce(ContainerObservation) -> ContainerObservation,
    newer: impl FnOnce(ContainerObservation) -> ContainerObservation,
) -> bool {
    let cluster = Cluster::new();
    set_out_beside(
        &cluster,
        older(copy(1, &cluster.local, 1)),
        vec![newer(copy(2, &cluster.peer, 2))],
        Some,
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn replaced_by_a_new_pre_deploy_hook() {
    assert!(
        replaced_by(
            |copy| copy,
            |copy| respec(copy, |spec| {
                spec.pre_deploy =
                    Some(serde_json::from_value(json!({ "command": ["migrate"] })).unwrap());
            })
        )
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn replaced_by_an_always_pull() {
    assert!(
        replaced_by(
            |copy| copy,
            |copy| respec(copy, |spec| spec.container.pull_policy = PullPolicy::Always)
        )
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn replaced_by_a_lowered_memory_limit() {
    assert!(replaced_by(|copy| memory(copy, 1 << 30), |copy| memory(copy, 1 << 29)).await);
}

#[tokio::test(start_paused = true)]
async fn kept_beside_a_raised_memory_limit() {
    assert!(
        !replaced_by(
            |copy| memory(copy, 1 << 29),
            |copy| replicas(memory(copy, 1 << 30), 2)
        )
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn replaced_by_other_environment_values() {
    assert!(replaced_by(|copy| greeting(copy, "old"), |copy| greeting(copy, "new")).await);
}

#[tokio::test(start_paused = true)]
async fn kept_beside_equal_environment_values() {
    assert!(
        !replaced_by(
            |copy| greeting(copy, "same"),
            |copy| replicas(greeting(copy, "same"), 2)
        )
        .await
    );
}

/// A scale from 1 to 2 keeps the gen-1 copy beside the new gen-2 one.
#[tokio::test(start_paused = true)]
async fn kept_by_a_scale_up() {
    assert!(!replaced_by(|copy| copy, |copy| replicas(copy, 2)).await);
}

/// A Deploy while this Machine was Down started the one replica elsewhere.
#[tokio::test(start_paused = true)]
async fn replaced_by_an_identical_failover_copy() {
    assert!(replaced_by(|copy| copy, |copy| copy).await);
}

/// With 2 replicas, a Deploy while this Machine was Down kept the peer's gen-1 copy
/// and started a gen-2 one. The gen-1 copy with the larger id ranks past 2.
#[tokio::test(start_paused = true)]
async fn failover_ranks_out_the_gen_1_copy_with_the_larger_id() {
    let cluster = Cluster::new();
    let kept = copy(5, &cluster.peer, 1);
    let started = replicas(copy(7, &cluster.proxy, 2), 2);

    assert!(
        set_out_beside(
            &cluster,
            copy(6, &cluster.local, 1),
            vec![kept.clone(), started.clone()],
            Some
        )
        .await
    );
    assert!(
        !set_out_beside(
            &cluster,
            copy(4, &cluster.local, 1),
            vec![kept, started],
            Some
        )
        .await
    );
}

/// Two Machines back at once, each judging its own gen-1 copy from the same view,
/// set exactly one of them Out.
#[tokio::test(start_paused = true)]
async fn two_machines_judging_at_once_drop_one_copy() {
    let cluster = Cluster::new();
    let here = copy(4, &cluster.local, 1);
    let there = copy(5, &cluster.peer, 1);
    let started = replicas(copy(7, &cluster.proxy, 2), 2);
    let all = [&here, &there, &started];

    let (here_outs, there_outs) = tokio::join!(
        outs(host_for(&cluster, &cluster.local, &all, Some)),
        outs(host_for(&cluster, &cluster.peer, &all, Some)),
    );

    assert_eq!((here_outs, there_outs), (Vec::new(), vec![out(&there)]));
}

#[tokio::test(start_paused = true)]
async fn kept_when_an_unreadable_sibling_ranks_above_it() {
    let cluster = Cluster::new();
    let unreadable = copy(5, &cluster.peer, 1);
    let started = replicas(copy(7, &cluster.proxy, 2), 2);
    let peer = cluster.peer.id;

    assert!(
        !set_out_beside(
            &cluster,
            copy(6, &cluster.local, 1),
            vec![unreadable, started],
            |copy| (copy.machine_id != peer).then_some(copy)
        )
        .await
    );
}

/// One Machine cannot confirm the other's copy, so their views differ. However
/// either decides, the Service keeps its 2 replicas.
#[tokio::test(start_paused = true)]
async fn two_machines_with_different_answers_keep_the_replica_count() {
    let cluster = Cluster::new();
    let here = copy(4, &cluster.local, 1);
    let there = copy(5, &cluster.peer, 1);
    let started = replicas(copy(7, &cluster.proxy, 2), 2);
    let all = [&here, &there, &started];
    let blind_to = |hidden: MachineId| {
        move |copy: ContainerObservation| (copy.machine_id != hidden).then_some(copy)
    };

    for (here_sees, there_sees) in [
        (blind_to(cluster.peer.id), blind_to(cluster.proxy.id)),
        (blind_to(cluster.proxy.id), blind_to(cluster.local.id)),
    ] {
        let (here_outs, there_outs) = tokio::join!(
            outs(host_for(&cluster, &cluster.local, &all, here_sees)),
            outs(host_for(&cluster, &cluster.peer, &all, there_sees)),
        );

        assert!(all.len() - here_outs.len() - there_outs.len() >= 2);
    }
}

/// Copies one Deploy started differ in update order alone when one replaced a copy
/// holding a host port, which stops first, and the other is new, which starts first.
#[tokio::test(start_paused = true)]
async fn replaced_by_one_deploy_that_both_replaced_and_started_copies() {
    let cluster = Cluster::new();
    let order = |copy, order| respec(copy, |spec| spec.update.order = order);

    assert!(
        set_out_beside(
            &cluster,
            copy(1, &cluster.local, 1),
            vec![
                order(
                    replicas(newer_image(copy(3, &cluster.peer, 2)), 2),
                    UpdateOrder::StopFirst
                ),
                order(
                    replicas(newer_image(copy(4, &cluster.proxy, 2)), 2),
                    UpdateOrder::StartFirst
                ),
            ],
            Some,
        )
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn kept_beside_an_identical_newer_copy_of_a_global_service() {
    let cluster = Cluster::new();
    let global = |copy| respec(copy, |spec| spec.mode = ServiceMode::Global);

    assert!(
        !set_out_beside(
            &cluster,
            global(copy(1, &cluster.local, 1)),
            vec![global(copy(2, &cluster.peer, 2))],
            Some,
        )
        .await
    );
}

/// The pass ranks the local copy third of 2 when it starts fetching specs. Before it
/// sends the Out, a Deploy has `then` happen. This Machine's ingress has routed
/// every copy of both views.
async fn set_out_after(then: impl FnOnce(&Cluster, &mut Vec<ContainerObservation>)) -> bool {
    let cluster = Cluster::new();
    let local = copy(6, &cluster.local, 1);
    let mut copies = vec![
        local.clone(),
        copy(5, &cluster.peer, 1),
        replicas(copy(7, &cluster.proxy, 2), 2),
    ];
    let (host, mut own) = host_for(
        &cluster,
        &cluster.local,
        &copies.iter().collect::<Vec<_>>(),
        Some,
    );
    then(&cluster, &mut copies);
    let (later, later_own) = host_for(
        &cluster,
        &cluster.local,
        &copies.iter().collect::<Vec<_>>(),
        Some,
    );
    for (service, routed) in later_own {
        own.entry(service).or_default().extend(routed);
    }
    let later = later.observed.lock().unwrap().pop_front().unwrap();
    host.observed.lock().unwrap().push_back(later);
    match outs((host, own)).await.as_slice() {
        [] => false,
        [want] if *want == out(&local) => true,
        other => panic!("unexpected wants {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn set_out_when_the_view_holds_until_the_out() {
    assert!(set_out_after(|_, _| {}).await);
}

#[tokio::test(start_paused = true)]
async fn kept_when_a_deploy_retires_the_newer_copy_during_the_fetch() {
    assert!(
        !set_out_after(|_, copies| {
            copies.pop();
        })
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn kept_when_a_newer_gen_appears_during_the_fetch() {
    assert!(
        !set_out_after(|cluster, copies| {
            copies.push(replicas(copy(8, &cluster.proxy, 3), 2));
        })
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn a_new_generation_of_the_same_container_needs_its_own_confirmation() {
    assert!(
        !set_out_after(|_, copies| {
            copies
                .last_mut()
                .unwrap()
                .try_update(|parts| parts.r#gen = Some(Gen::new(3)))
                .unwrap();
        })
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn replaced_once_the_owner_answers_on_a_later_try() {
    let cluster = Cluster::new();
    let older = greeting(copy(1, &cluster.local, 1), "old");
    let newer = greeting(copy(2, &cluster.peer, 2), "new");
    let (host, own) = host_for(&cluster, &cluster.local, &[&older, &newer], Some);
    host.refusals.lock().unwrap().insert(newer.container_id, 3);

    assert_eq!(outs((host, own)).await, vec![out(&older)]);
}

#[tokio::test(start_paused = true)]
async fn kept_when_the_owner_reports_another_gen() {
    let cluster = Cluster::new();
    let older = greeting(copy(1, &cluster.local, 1), "old");
    let newer = greeting(copy(2, &cluster.peer, 2), "new");
    let peer = cluster.peer.id;

    assert!(
        !set_out_beside(&cluster, older, vec![newer], |mut copy| {
            if copy.machine_id == peer {
                copy.try_update(|parts| parts.r#gen = Some(Gen::new(3)))
                    .unwrap();
            }
            Some(copy)
        })
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn kept_when_the_newer_copys_owner_does_not_answer() {
    let cluster = Cluster::new();
    let older = greeting(copy(1, &cluster.local, 1), "old");
    let newer = greeting(copy(2, &cluster.peer, 2), "new");
    let local = cluster.local.id;

    assert!(
        !set_out_beside(&cluster, older, vec![newer], |copy| (copy.machine_id
            == local)
            .then_some(copy))
        .await
    );
}

#[test]
fn counts_a_copy_whose_newest_sibling_went_unconfirmed_as_unjudged() {
    let cluster = Cluster::new();
    let observed = cluster.acked_everywhere();
    let heard = BTreeMap::from([(
        api(),
        observed
            .routes
            .iter()
            .map(|(proxy, routed)| {
                let routed = routed.iter().map(|copy| (*copy, Routed::In)).collect();
                (*proxy, Heard::Answered(BTreeMap::from([(api(), routed)])))
            })
            .collect(),
    )]);
    let candidates = super::candidates(&cluster.local.id, &observed.observed, &heard);
    let specs = BTreeMap::from([(cluster.old.container_id, cluster.old.resolved_spec.clone())]);

    assert_eq!(super::superseded(&candidates, &specs), (Vec::new(), 1));
}

/// The boot pass and rotation's `confirm_newer` read an owner's answer through
/// `confirmed_row`, so one row and answer decide alike in both.
#[tokio::test(start_paused = true)]
async fn a_row_and_an_answer_are_confirmed_alike_by_the_pass_and_the_predicate() {
    let cluster = Cluster::new();
    let newer = greeting(copy(2, &cluster.peer, 2), "new");
    let stored = row(&newer);
    let moved = |update: fn(&mut ContainerObservation)| {
        let mut answer = newer.clone();
        update(&mut answer);
        answer
    };
    let answers = [
        (Some(newer.clone()), true),
        (
            Some(moved(|answer| {
                answer
                    .try_update(|parts| parts.machine_id = MachineId::random())
                    .unwrap();
            })),
            false,
        ),
        (
            Some(moved(|answer| {
                answer
                    .try_update(|parts| parts.r#gen = Some(Gen::new(3)))
                    .unwrap();
            })),
            false,
        ),
        (
            Some(moved(|answer| {
                answer
                    .try_update(|parts| parts.rotation = Some(CopyRotation::Out))
                    .unwrap();
            })),
            false,
        ),
        (None, false),
    ];
    for (answer, confirmed) in answers {
        let mut host = FakeHost::new(&cluster.local, cluster.acked_everywhere());
        host.answers.clear();
        host.answers
            .extend(answer.clone().map(|answer| (stored.container_id, answer)));
        let by_pass = super::confirmed(&host, &stored, Instant::now())
            .await
            .map(|(spec, _)| spec);
        let by_predicate =
            answer.and_then(|answer| crate::mesh_peer::confirmed_row(&stored, answer));
        assert_eq!(by_pass.is_some(), confirmed);
        assert_eq!(by_pass, by_predicate);
    }
}

#[tokio::test(start_paused = true)]
async fn kept_when_this_machine_cannot_read_its_copy() {
    let cluster = Cluster::new();
    let older = greeting(copy(1, &cluster.local, 1), "old");
    let newer = greeting(copy(2, &cluster.peer, 2), "new");
    let peer = cluster.peer.id;

    assert!(
        !set_out_beside(&cluster, older, vec![newer], |copy| (copy.machine_id
            == peer)
            .then_some(copy))
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn kept_when_the_owner_reports_the_newer_copy_out() {
    let cluster = Cluster::new();
    let older = greeting(copy(1, &cluster.local, 1), "old");
    let newer = greeting(copy(2, &cluster.peer, 2), "new");
    let peer = cluster.peer.id;

    assert!(
        !set_out_beside(&cluster, older, vec![newer], |mut copy| {
            if copy.machine_id == peer {
                copy.try_update(|parts| parts.rotation = Some(CopyRotation::Out))
                    .unwrap();
            }
            Some(copy)
        })
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn kept_beside_an_older_differing_gen_when_the_newest_matches() {
    let cluster = Cluster::new();

    assert!(
        !set_out_beside(
            &cluster,
            copy(1, &cluster.local, 1),
            vec![
                newer_image(copy(3, &cluster.peer, 2)),
                replicas(copy(4, &cluster.peer, 3), 2)
            ],
            Some,
        )
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn replaced_by_the_newest_gen_when_an_older_one_matches() {
    let cluster = Cluster::new();

    assert!(
        set_out_beside(
            &cluster,
            copy(1, &cluster.local, 1),
            vec![
                copy(3, &cluster.peer, 2),
                newer_image(copy(4, &cluster.peer, 3))
            ],
            Some,
        )
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn replaced_by_identical_always_pull_siblings() {
    let cluster = Cluster::new();
    let always = |copy| {
        newer_image(respec(copy, |spec| {
            spec.container.pull_policy = PullPolicy::Always;
        }))
    };

    assert!(
        set_out_beside(
            &cluster,
            copy(1, &cluster.local, 1),
            vec![
                always(copy(3, &cluster.peer, 2)),
                always(copy(4, &cluster.peer, 2))
            ],
            Some,
        )
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn kept_when_the_newest_siblings_disagree() {
    let cluster = Cluster::new();

    assert!(
        !set_out_beside(
            &cluster,
            copy(1, &cluster.local, 1),
            vec![
                newer_image(copy(3, &cluster.peer, 2)),
                respec(copy(4, &cluster.peer, 2), |spec| {
                    spec.container.pull_policy = PullPolicy::Always;
                })
            ],
            Some,
        )
        .await
    );
}

#[tokio::test(start_paused = true)]
async fn equal_gen() {
    let cluster = Cluster::new();
    let same = copy(2, &cluster.peer, 1);
    let observed = observed(
        &[&cluster.local, &cluster.peer, &cluster.proxy],
        vec![cluster.old.clone(), same.clone()],
        routes(&[
            (&cluster.local, &[&same]),
            (&cluster.peer, &[&same]),
            (&cluster.proxy, &[&same]),
        ]),
    );

    assert!(pass(&cluster.local, observed).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn asks_a_silent_proxy_again_until_it_answers() {
    let cluster = Cluster::new();
    let observed = cluster.acked_everywhere();
    let own = own_acks(&cluster.local, &observed);
    let host = FakeHost::new(&cluster.local, observed);
    host.silent.lock().unwrap().insert(cluster.proxy.id, 2);

    run(host.clone(), synced(), own).await;

    assert_eq!(host.wants(), vec![out(&cluster.old)]);
}

#[tokio::test(start_paused = true)]
async fn a_proxy_that_never_answers_keeps_the_copy_in_and_leaves_the_out_margin() {
    let cluster = Cluster::new();
    let observed = cluster.acked_everywhere();
    let own = own_acks(&cluster.local, &observed);
    let host = FakeHost::new(&cluster.local, observed);
    host.silent
        .lock()
        .unwrap()
        .insert(cluster.proxy.id, usize::MAX);
    let started = Instant::now();

    run(host.clone(), synced(), own).await;

    assert!(host.wants().is_empty());
    assert!(started.elapsed() <= BOOT_PASS_WAIT - Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn stale_own_row_does_not_ack() {
    let cluster = Cluster::new();
    let host = FakeHost::new(&cluster.local, cluster.acked_everywhere());

    run(host.clone(), synced(), BTreeMap::new()).await;

    assert!(
        host.wants().is_empty(),
        "this Machine's row predates its power-off, and its ingress has not acked the Service since"
    );
}

#[tokio::test(start_paused = true)]
async fn an_ingress_preference_cannot_excuse_a_missing_answer() {
    let mut cluster = Cluster::new();
    cluster.proxy.accepts_ingress = false;
    let observed = observed(
        &[&cluster.local, &cluster.peer, &cluster.proxy],
        vec![cluster.old.clone(), cluster.new.clone()],
        routes(&[
            (&cluster.local, &[&cluster.new]),
            (&cluster.peer, &[&cluster.new]),
        ]),
    );

    assert!(pass(&cluster.local, observed).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_machine_without_ingress_that_still_acks_must_ack_the_new_copy() {
    let mut cluster = Cluster::new();
    cluster.proxy.accepts_ingress = false;
    let observed = observed(
        &[&cluster.local, &cluster.peer, &cluster.proxy],
        vec![cluster.old.clone(), cluster.new.clone()],
        routes(&[
            (&cluster.local, &[&cluster.new]),
            (&cluster.peer, &[&cluster.new]),
            (&cluster.proxy, &[&cluster.old]),
        ]),
    );

    assert!(pass(&cluster.local, observed).await.is_empty());
}

fn exited(copy: &ContainerObservation) -> ContainerObservation {
    let mut parts = ployz_core::ContainerObservationParts::from(copy.clone());
    parts.runtime = ContainerRuntimeObservation::Exited { code: 1 };
    ContainerObservation::try_from(parts).unwrap()
}

fn without_proxies(newer: impl FnOnce(&Cluster) -> ContainerObservation) -> (Cluster, View) {
    proxyless(|cluster| vec![cluster.old.clone(), newer(cluster)])
}

fn proxyless(copies: impl FnOnce(&Cluster) -> Vec<ContainerObservation>) -> (Cluster, View) {
    let mut cluster = Cluster::new();
    for machine in [&mut cluster.local, &mut cluster.peer, &mut cluster.proxy] {
        machine.accepts_ingress = false;
    }
    let observed = observed(
        &[&cluster.local, &cluster.peer, &cluster.proxy],
        copies(&cluster)
            .into_iter()
            .map(|copy| respec(copy, |spec| spec.ports.clear()))
            .collect(),
        BTreeMap::new(),
    );
    (cluster, observed)
}

#[tokio::test(start_paused = true)]
async fn with_no_proxy_an_exited_old_copy_beside_a_serving_newer_one_retires() {
    let (cluster, observed) = proxyless(|cluster| vec![exited(&cluster.old), cluster.new.clone()]);

    assert_eq!(
        pass(&cluster.local, observed).await,
        vec![out(&cluster.old)]
    );
}

#[tokio::test(start_paused = true)]
async fn with_no_proxy_a_serving_newer_copy_retires_the_old_one() {
    let (cluster, observed) = without_proxies(|cluster| cluster.new.clone());

    assert_eq!(
        pass(&cluster.local, observed).await,
        vec![out(&cluster.old)]
    );
}

#[tokio::test(start_paused = true)]
async fn with_no_proxy_an_exited_newer_copy_retires_nothing() {
    let (cluster, observed) = without_proxies(|cluster| exited(&cluster.new));

    assert!(pass(&cluster.local, observed).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn with_no_proxy_a_newer_copy_its_owner_reports_exited_retires_nothing() {
    let (cluster, observed) = without_proxies(|cluster| cluster.new.clone());
    let own = own_acks(&cluster.local, &observed);
    let mut host = FakeHost::new(&cluster.local, observed);
    let newer = host.answers.get_mut(&cluster.new.container_id).unwrap();
    *newer = exited(newer);

    run(host.clone(), synced(), own).await;

    assert!(host.wants().is_empty());
}

#[tokio::test(start_paused = true)]
async fn with_no_proxy_a_silent_newest_sibling_blocks_retirement() {
    let mut twin = None;
    let (cluster, observed) = proxyless(|cluster| {
        let copy = newer_image(copy(3, &cluster.proxy, 2));
        twin = Some(copy.clone());
        vec![cluster.old.clone(), cluster.new.clone(), copy]
    });
    let twin = twin.unwrap();
    let own = own_acks(&cluster.local, &observed);
    let mut host = FakeHost::new(&cluster.local, observed);
    host.answers.remove(&twin.container_id);

    run(host.clone(), synced(), own).await;

    assert!(host.wants().is_empty());
}

#[tokio::test(start_paused = true)]
async fn first_sync_counts_toward_the_deadline() {
    let cluster = Cluster::new();
    let observed = cluster.acked_everywhere();
    let own = own_acks(&cluster.local, &observed);
    let host = FakeHost::new(&cluster.local, observed);
    let (_sync, never_synced) = watch::channel(false);
    let started = Instant::now();

    run(host.clone(), never_synced, own).await;

    assert_eq!(started.elapsed(), BOOT_PASS_WAIT);
    assert!(host.wants().is_empty());
}

const SETTLING: Unready = Unready::Settling("An owner's inventory is not current yet.");

/// The Outs a pass sends when its sweeps read `views` in turn, and how long it ran.
async fn through(
    cluster: &Cluster,
    views: Vec<Result<View, Unready>>,
) -> (Vec<ContainerWant>, Duration) {
    let observed = cluster.acked_everywhere();
    let own = own_acks(&cluster.local, &observed);
    let host = FakeHost::new(&cluster.local, observed);
    *host.observed.lock().unwrap() = views.into();
    let started = Instant::now();
    run(host.clone(), synced(), own).await;
    (host.wants(), started.elapsed())
}

#[tokio::test(start_paused = true)]
async fn waits_for_inventories_still_settling_at_boot() {
    let cluster = Cluster::new();
    let view = cluster.acked_everywhere();

    let (wants, _) = through(&cluster, vec![Err(SETTLING), Err(SETTLING), Ok(view)]).await;

    assert_eq!(wants, vec![out(&cluster.old)]);
}

#[tokio::test(start_paused = true)]
async fn waits_out_an_inventory_gap_between_sweeps() {
    let cluster = Cluster::new();
    let view = cluster.acked_everywhere();

    let (wants, _) = through(&cluster, vec![Ok(view.clone()), Err(SETTLING), Ok(view)]).await;

    assert_eq!(wants, vec![out(&cluster.old)]);
}

#[tokio::test(start_paused = true)]
async fn a_view_that_never_settles_keeps_every_copy_in_within_the_settle_bound() {
    let (wants, took) = through(&Cluster::new(), vec![Err(SETTLING)]).await;

    assert!(wants.is_empty());
    assert!(took <= SETTLE, "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn gaps_between_sweeps_share_one_settle_bound() {
    let cluster = Cluster::new();
    let view = cluster.acked_everywhere();
    let mut views = vec![Ok(view)];
    views.extend(std::iter::repeat_n(Err(SETTLING), 64));

    let (wants, took) = through(&cluster, views).await;

    assert!(wants.is_empty());
    assert!(took <= SETTLE, "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn a_machine_that_cannot_clean_up_skips_at_once() {
    let cluster = Cluster::new();
    let view = cluster.acked_everywhere();
    let never =
        Unready::Never("Boot cleanup needs undisputed assignments for this Machine and a peer.");

    let (wants, took) = through(&cluster, vec![Err(SETTLING), Err(never), Ok(view)]).await;

    assert!(wants.is_empty());
    assert!(took < SETTLE, "{took:?}");
}

/// The newer copy's owner stops answering after the first fetch, and the second
/// sweep reads the record as `record`.
async fn set_out_when_the_record_reads(record: u64) -> bool {
    let cluster = Cluster::new();
    let view = cluster.acked_everywhere();
    let mut later = view.clone();
    later.observed.record = record;
    later.gone.insert(cluster.new.container_id);

    match through(&cluster, vec![Ok(view), Ok(later)])
        .await
        .0
        .as_slice()
    {
        [] => false,
        [want] if *want == out(&cluster.old) => true,
        other => panic!("unexpected wants {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn set_out_on_a_spec_confirmed_under_the_same_record() {
    assert!(set_out_when_the_record_reads(0).await);
}

#[tokio::test(start_paused = true)]
async fn kept_when_the_record_changes_after_the_fetch() {
    assert!(!set_out_when_the_record_reads(1).await);
}
