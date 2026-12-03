use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

use futures_util::FutureExt;
use ployz_core::{
    ContainerId, MachineId, Namespace, QualifiedService, RoutesBatch, RpcError, ServiceName,
    ServiceRoutes,
};
use tokio::time::Instant;

use super::RouteWatch;

fn service(name: &str) -> QualifiedService {
    QualifiedService::new(
        Namespace::parse("app").unwrap(),
        ServiceName::parse(name).unwrap(),
    )
}

/// Every read the fake Machine answered: when it was sent and what it named.
#[derive(Default)]
struct Machine {
    sent: Mutex<Vec<(Instant, BTreeSet<QualifiedService>)>>,
    /// Each read answers after this long.
    latency: Duration,
}

impl Machine {
    async fn read(&self, services: BTreeSet<QualifiedService>) -> Result<RoutesBatch, RpcError> {
        let sent = Instant::now();
        self.sent.lock().unwrap().push((sent, services.clone()));
        tokio::time::sleep(self.latency).await;
        let machine = machine_id('1');
        Ok(RoutesBatch {
            services: services
                .into_iter()
                .map(|service| ServiceRoutes {
                    routes: [(machine, Some(BTreeSet::from([copy_of(&service)])))].into(),
                    service,
                })
                .collect(),
            complete: true,
            down: BTreeSet::new(),
            fenced_retries: Default::default(),
        })
    }

    fn sent(&self) -> Vec<(Instant, BTreeSet<QualifiedService>)> {
        self.sent.lock().unwrap().clone()
    }
}

/// A copy id that only `service` routes, so each waiter can tell its answer apart.
fn copy_of(service: &QualifiedService) -> ContainerId {
    let digits: String = service
        .name
        .as_str()
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ContainerId::parse(format!("{digits:0<64}")).unwrap()
}

fn machine_id(hex: char) -> MachineId {
    MachineId::parse(hex.to_string().repeat(32)).unwrap()
}

#[tokio::test(start_paused = true)]
async fn waiters_on_one_observer_share_each_read_and_each_gets_its_own_service() {
    let machine = Machine {
        latency: Duration::from_millis(30),
        ..Machine::default()
    };
    let watch = RouteWatch::default();
    let services: Vec<_> = (0..50).map(|at| service(&format!("s{at}"))).collect();
    let (watch, machine) = (&watch, &machine);
    let reads = futures_util::future::join_all(services.iter().map(|wanted| async move {
        let mut answers = Vec::new();
        for _ in 0..3 {
            let asked = Instant::now();
            answers.push(watch.read(None, wanted, |names| machine.read(names)).await);
            tokio::time::sleep_until(asked + crate::deploy::cleanup::ACK_POLL).await;
        }
        (wanted, answers)
    }))
    .await;
    for (wanted, answers) in reads {
        for answer in answers {
            let read = answer.unwrap();
            assert_eq!(
                read.routes.values().next().unwrap().as_ref().unwrap(),
                &BTreeSet::from([copy_of(wanted)])
            );
        }
    }
    assert_eq!(
        machine.sent().len(),
        3,
        "one read per poll for all 50 waiters"
    );
}

#[tokio::test(start_paused = true)]
async fn a_waiter_that_asks_while_a_read_is_out_gets_a_later_one() {
    let machine = Machine {
        latency: Duration::from_millis(100),
        ..Machine::default()
    };
    let watch = RouteWatch::default();
    let api = service("api");
    let first = watch.read(None, &api, |names| machine.read(names));
    let later = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let asked = Instant::now();
        watch
            .read(None, &api, |names| machine.read(names))
            .await
            .unwrap();
        asked
    };
    let (first, asked) = tokio::join!(first, later);
    first.unwrap();
    let sent = machine.sent();
    let [_, (second, _)] = sent.as_slice() else {
        panic!("two reads: {sent:?}");
    };
    assert!(
        *second >= asked,
        "the answer was read after the waiter asked"
    );
}

#[tokio::test(start_paused = true)]
async fn a_leader_dropped_mid_read_hands_its_waiters_to_a_later_read() {
    let machine = Machine {
        latency: Duration::from_millis(100),
        ..Machine::default()
    };
    let watch = RouteWatch::default();
    let (api, web) = (service("api"), service("web"));
    let mut leader = Box::pin(watch.read(None, &api, |names| machine.read(names)).fuse());
    let follower = watch.read(None, &web, |names| machine.read(names));
    let mut follower = std::pin::pin!(follower.fuse());
    tokio::select! {
        biased;
        () = tokio::time::sleep(Duration::from_millis(50)) => {}
        _ = &mut leader => panic!("the leader's read takes 100 ms"),
        _ = &mut follower => panic!("the follower waits on the leader's read"),
    }
    drop(leader);
    let read = tokio::time::timeout(Duration::from_secs(5), follower)
        .await
        .expect("the follower is answered without its leader")
        .unwrap();
    assert!(
        read.routes
            .values()
            .next()
            .unwrap()
            .as_ref()
            .unwrap()
            .contains(&copy_of(&web))
    );
    let sent = machine.sent();
    let [_, (_, again)] = sent.as_slice() else {
        panic!("two reads: {sent:?}");
    };
    assert!(again.contains(&web));
}

#[tokio::test(start_paused = true)]
async fn a_leader_dropped_before_its_read_goes_out_hands_the_round_on() {
    let machine = Machine::default();
    let watch = RouteWatch::default();
    let (api, web) = (service("api"), service("web"));
    // A first read sets the next round's earliest start one poll ahead.
    watch
        .read(None, &api, |names| machine.read(names))
        .await
        .unwrap();
    let leader = Box::pin(watch.read(None, &api, |names| machine.read(names)));
    let follower = watch.read(None, &web, |names| machine.read(names));
    let mut follower = std::pin::pin!(follower);
    let mut leader = Some(leader);
    tokio::select! {
        biased;
        () = tokio::time::sleep(Duration::from_millis(50)) => {}
        _ = leader.as_mut().unwrap() => panic!("the round waits for its start"),
        _ = &mut follower => panic!("the round waits for its start"),
    }
    leader.take();
    tokio::time::timeout(Duration::from_secs(5), follower)
        .await
        .expect("another waiter leads the round")
        .unwrap();
    assert_eq!(machine.sent().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn observers_read_apart() {
    let machine = Machine::default();
    let watch = RouteWatch::default();
    let api = service("api");
    let (owner, entry) = (machine_id('7'), None);
    let (from_owner, from_entry) = tokio::join!(
        watch.read(Some(&owner), &api, |names| machine.read(names)),
        watch.read(entry, &api, |names| machine.read(names)),
    );
    from_owner.unwrap();
    from_entry.unwrap();
    assert_eq!(
        machine.sent().len(),
        2,
        "each observer's view is its own read"
    );
}
