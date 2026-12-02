use std::{io, time::Duration};

use bytes::Bytes;
use ployz_core::{Machine, WireGuardPublicKey};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};
use tokio_stream::wrappers::UnboundedReceiverStream;

use super::{Addresses, follow};
use crate::{
    backoff::Doubling,
    corrosion::{ReplicatedStore, Subscription, fake_cluster},
    dns::tests::machine,
};

const SETTLE: Duration = Duration::from_secs(5);
const NO_REFRESH: Duration = Duration::from_secs(3600);

struct Fed {
    feed: mpsc::UnboundedSender<Result<Bytes, io::Error>>,
    latest: watch::Receiver<Option<Addresses>>,
    followed: JoinHandle<()>,
}

impl Fed {
    fn start(replicated: &ReplicatedStore, refresh: Duration) -> Self {
        let deadline = tokio::time::Instant::now() + crate::corrosion::IO_TIMEOUT;
        Self::opening(replicated, refresh, deadline)
    }

    fn opening(
        replicated: &ReplicatedStore,
        refresh: Duration,
        deadline: tokio::time::Instant,
    ) -> Self {
        let (feed, received) = mpsc::unbounded_channel();
        let (publish, latest) = watch::channel(None);
        let replicated = replicated.clone();
        let followed = tokio::spawn(async move {
            let rows = Subscription::streaming(UnboundedReceiverStream::new(received));
            let mut backoff = Doubling::between(refresh, refresh);
            follow(&replicated, rows, &publish, refresh, deadline, &mut backoff).await;
        });
        Self {
            feed,
            latest,
            followed,
        }
    }

    fn send(&self, events: &[Value]) {
        let mut lines = String::new();
        for event in events {
            lines.push_str(&event.to_string());
            lines.push('\n');
        }
        self.feed.send(Ok(Bytes::from(lines))).unwrap();
    }

    fn snapshot(&self, machines: &[&Machine]) {
        let mut events = vec![json!({"columns": ["id", "info"]})];
        events.extend(
            machines
                .iter()
                .map(|machine| json!({"row": [1, cells(machine)]})),
        );
        events.push(json!({"eoq": {"time": 0.0}}));
        self.send(&events);
    }

    async fn published(&mut self, machines: &[&Machine]) {
        let expected = addresses(machines);
        let published = matches!(
            tokio::time::timeout(
                SETTLE,
                self.latest
                    .wait_for(|latest| latest.as_ref() == Some(&expected)),
            )
            .await,
            Ok(Ok(_))
        );
        assert!(
            published,
            "published {:?}, expected {expected:?}",
            *self.latest.borrow()
        );
    }

    async fn ended(self) -> Option<Addresses> {
        tokio::time::timeout(SETTLE, self.followed)
            .await
            .expect("the subscription is let go")
            .unwrap();
        self.latest.borrow().clone()
    }
}

fn cells(machine: &Machine) -> Value {
    json!([machine.id, serde_json::to_string(machine).unwrap()])
}

fn change(kind: &str, cells: Value) -> Value {
    json!({"change": [kind, 1, cells, 1]})
}

fn addresses(machines: &[&Machine]) -> Addresses {
    machines
        .iter()
        .map(|machine| (machine.id, machine.management_address()))
        .collect()
}

fn rekeyed(machine: &Machine, key: u8) -> Machine {
    Machine {
        public_key: WireGuardPublicKey([key; 32]),
        ..machine.clone()
    }
}

async fn table(machines: &[&Machine]) -> (ReplicatedStore, JoinHandle<()>) {
    let (replicated, server) = fake_cluster::store().await;
    for machine in machines {
        replicated.publish_local_machine(machine).await.unwrap();
    }
    (replicated, server)
}

#[tokio::test]
async fn changes_replace_and_remove_addresses_and_an_empty_document_removes_one() {
    let (peer, other, joined) = (machine(1), machine(2), machine(3));
    let (replicated, server) = table(&[&peer, &other]).await;
    let mut fed = Fed::start(&replicated, NO_REFRESH);
    fed.snapshot(&[&peer, &other]);
    fed.published(&[&peer, &other]).await;

    let moved = rekeyed(&peer, 9);
    fed.send(&[change("update", cells(&moved))]);
    fed.published(&[&moved, &other]).await;
    fed.send(&[change("update", json!([other.id, "{}"]))]);
    fed.published(&[&moved]).await;
    fed.send(&[change("delete", cells(&moved))]);
    fed.published(&[]).await;
    fed.send(&[change("insert", cells(&joined))]);
    fed.published(&[&joined]).await;

    server.abort();
}

#[tokio::test]
async fn an_interrupted_resnapshot_publishes_none_of_its_rows() {
    let (peer, other) = (machine(1), machine(2));
    let (replicated, server) = table(&[&peer, &other]).await;
    let mut fed = Fed::start(&replicated, NO_REFRESH);
    fed.snapshot(&[&peer, &other]);
    fed.published(&[&peer, &other]).await;

    fed.send(&[
        json!({"columns": ["id", "info"]}),
        json!({"row": [1, cells(&peer)]}),
    ]);
    fed.feed
        .send(Err(io::Error::other("connection reset")))
        .unwrap();

    let latest = fed.ended().await;
    assert_eq!(latest, Some(addresses(&[&peer, &other])));
    server.abort();
}

#[tokio::test]
async fn a_row_naming_another_machine_keeps_the_last_addresses() {
    let (peer, other) = (machine(1), machine(2));
    let (replicated, server) = table(&[&peer, &other]).await;
    let mut fed = Fed::start(&replicated, NO_REFRESH);
    fed.snapshot(&[&peer, &other]);
    fed.published(&[&peer, &other]).await;

    let misfiled = json!([peer.id, serde_json::to_string(&other).unwrap()]);
    fed.send(&[change("update", misfiled)]);

    let latest = fed.ended().await;
    assert_eq!(latest, Some(addresses(&[&peer, &other])));
    server.abort();
}

#[tokio::test]
async fn a_snapshot_a_direct_read_disagrees_with_is_not_promoted() {
    let peer = machine(1);
    let moved = rekeyed(&peer, 9);
    let (replicated, server) = table(&[&moved]).await;
    let fed = Fed::start(&replicated, NO_REFRESH);
    fed.snapshot(&[&peer]);

    let latest = fed.ended().await;
    assert_eq!(latest, Some(addresses(&[&moved])));
    server.abort();
}

#[tokio::test]
async fn a_direct_read_that_disagrees_retires_the_subscription_before_it_publishes() {
    let peer = machine(1);
    let (replicated, server) = table(&[&peer]).await;
    let mut fed = Fed::start(&replicated, Duration::from_millis(50));
    fed.snapshot(&[&peer]);
    fed.published(&[&peer]).await;

    let moved = rekeyed(&peer, 9);
    replicated.publish_local_machine(&moved).await.unwrap();
    let feed = fed.feed.clone();

    let latest = fed.ended().await;
    assert_eq!(latest, Some(addresses(&[&moved])));
    assert!(
        feed.send(Ok(Bytes::from(change("update", cells(&peer)).to_string())))
            .is_err(),
        "a change the retired subscription still carried could land on the repair"
    );
    server.abort();
}

#[tokio::test]
async fn a_snapshot_still_open_at_the_refresh_falls_back_to_the_complete_table() {
    let peer = machine(1);
    let (replicated, server) = table(&[&peer]).await;
    let fed = Fed::start(&replicated, Duration::from_millis(50));
    fed.send(&[
        json!({"columns": ["id", "info"]}),
        json!({"row": [1, cells(&peer)]}),
    ]);

    let latest = fed.ended().await;
    assert_eq!(latest, Some(addresses(&[&peer])));
    server.abort();
}

#[tokio::test]
async fn a_first_snapshot_that_used_its_opening_deadline_falls_back_without_waiting_for_repair() {
    let peer = machine(1);
    let (replicated, server) = table(&[&peer]).await;
    let fed = Fed::opening(&replicated, NO_REFRESH, tokio::time::Instant::now());
    let latest = fed.ended().await;
    assert_eq!(latest, Some(addresses(&[&peer])));
    server.abort();
}
