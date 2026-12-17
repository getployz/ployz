use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, Mutex},
};

use iroh::{
    Endpoint, EndpointAddr, SecretKey,
    endpoint::{Connection, presets},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use ployz_core::{CertificateHost, IngressHost, Machine, WaypostPublicKey};
use tokio::sync::{oneshot, watch};
use zeroize::Zeroizing;

use super::{ALPN, Challenge, Exchange, Offer, Public, Request};
use crate::machine::{
    LocalMachine, LocalMachineRecord, RecordOwner, test_support::founder, waypost::endpoint_key,
};

struct Side {
    local: LocalMachine,
    records: watch::Sender<Arc<LocalMachineRecord>>,
    exchange: Exchange,
    router: Router,
    key: SecretKey,
    row: Machine,
}

async fn endpoint(key: SecretKey) -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap()
        .bind()
        .await
        .unwrap()
}

fn bound(ep: &Endpoint) -> std::net::SocketAddr {
    *ep.bound_sockets().first().unwrap()
}

type Change = Box<dyn FnOnce(&mut Vec<Machine>)>;
type Publish<'p> = Box<dyn Fn() + 'p>;

fn host() -> CertificateHost {
    CertificateHost::parse("app.example.com").unwrap()
}

fn offer(generation: u64) -> Offer {
    Offer {
        generation,
        fingerprint: [1; 32],
        manual: false,
        expires: super::now() + 3600,
    }
}

fn bundle() -> Arc<Zeroizing<Vec<u8>>> {
    Arc::new(Zeroizing::new(
        (0..200_000).map(|i| (i % 251) as u8).collect(),
    ))
}

struct Pair {
    a: Side,
    b: Side,
    _dir: tempfile::TempDir,
}

impl Pair {
    /// A fetches, B offers `offer(0)` for `host()`. Both are active ingress holders.
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let stores = [
            founder(&dir.path().join("a"), "a"),
            founder(&dir.path().join("b"), "b"),
        ];
        let rows: Vec<Machine> = stores
            .iter()
            .map(|store| store.record().machine().unwrap().clone())
            .collect();
        let mut built = Vec::new();
        for (mut store, row) in stores.into_iter().zip(rows.iter().cloned()) {
            store.set_assignments_for_test(rows.clone());
            let key = endpoint_key(store.record());
            let local = LocalMachine::new(RecordOwner::spawn(store).unwrap())
                .without_docker_or_volume_plugin();
            let (records, watched) = watch::channel(local.record());
            let ep = endpoint(key.clone()).await;
            let exchange = Exchange::new(watched, ep.clone());
            let router = Router::builder(ep).accept(ALPN, exchange.clone()).spawn();
            built.push(Side {
                local,
                records,
                exchange,
                router,
                key,
                row,
            });
        }
        let b = built.pop().unwrap();
        let a = built.pop().unwrap();
        let pair = Self { a, b, _dir: dir };
        pair.route(bound(pair.b.router.endpoint()));
        pair.serve(0);
        pair.want();
        pair
    }

    fn route(&self, addr: std::net::SocketAddr) {
        self.a
            .exchange
            .0
            .routes
            .lock()
            .unwrap()
            .insert(self.b.row.id, addr);
    }

    fn both(&self) -> BTreeSet<ployz_core::MachineId> {
        [self.a.row.id, self.b.row.id].into()
    }

    fn serve(&self, generation: u64) {
        self.b.exchange.publish(
            self.both(),
            [host()].into(),
            Public {
                offers: [(host(), offer(generation))].into(),
                challenges: BTreeMap::new(),
            },
            [(host(), bundle())].into(),
        );
    }

    fn want(&self) {
        self.a.exchange.publish(
            self.both(),
            [host()].into(),
            Public::default(),
            BTreeMap::new(),
        );
    }

    async fn fetch(&self, generation: u64) -> io::Result<Zeroizing<Vec<u8>>> {
        self.a
            .exchange
            .fetch(&self.b.row, &host(), &offer(generation))
            .await
    }

    async fn shutdown(self) {
        self.a.router.shutdown().await.unwrap();
        self.b.router.shutdown().await.unwrap();
    }
}

fn edit(side: &Side, change: impl FnOnce(&mut Vec<Machine>)) {
    side.records.send_modify(|record| {
        let record = Arc::make_mut(record);
        let mut rows = record.assignments().to_vec();
        change(&mut rows);
        record.set_assignments_for_test(rows);
    });
}

fn restore(side: &Side) {
    side.records.send_replace(side.local.record());
}

fn without(id: ployz_core::MachineId) -> impl FnOnce(&mut Vec<Machine>) {
    move |rows| rows.retain(|row| row.id != id)
}

fn rebound(id: ployz_core::MachineId) -> impl FnOnce(&mut Vec<Machine>) {
    move |rows| {
        for row in rows.iter_mut().filter(|row| row.id == id) {
            row.waypost_key =
                WaypostPublicKey(*SecretKey::from_bytes(&[9; 32]).public().as_bytes());
        }
    }
}

fn no_ingress(id: ployz_core::MachineId) -> impl FnOnce(&mut Vec<Machine>) {
    move |rows| {
        for row in rows.iter_mut().filter(|row| row.id == id) {
            row.accepts_ingress = false;
        }
    }
}

#[tokio::test]
async fn a_current_holder_receives_only_the_exact_current_offer() {
    let pair = Pair::new().await;
    assert_eq!(*pair.fetch(0).await.unwrap(), **bundle());
    let mut other = offer(0);
    other.fingerprint = [2; 32];
    assert!(
        pair.a
            .exchange
            .fetch(&pair.b.row, &host(), &other)
            .await
            .is_err()
    );
    let mut expired = offer(0);
    expired.expires = super::now() - 1;
    assert!(
        pair.a
            .exchange
            .fetch(&pair.b.row, &host(), &expired)
            .await
            .is_err()
    );
    let mut rebound = pair.b.row.clone();
    rebound.waypost_key = WaypostPublicKey(*SecretKey::from_bytes(&[9; 32]).public().as_bytes());
    assert!(
        pair.a
            .exchange
            .fetch(&rebound, &host(), &offer(0))
            .await
            .is_err()
    );
    assert_eq!(*pair.fetch(0).await.unwrap(), **bundle());
    pair.shutdown().await;
}

#[tokio::test]
async fn removal_rebinding_role_loss_or_withdrawal_at_either_end_refuses() {
    let pair = Pair::new().await;
    let (a, b) = (pair.a.row.id, pair.b.row.id);
    let changes: Vec<(&str, &Side, Change)> = vec![
        ("source dropped the caller", &pair.b, Box::new(without(a))),
        ("caller dropped the source", &pair.a, Box::new(without(b))),
        (
            "source sees the caller rebound",
            &pair.b,
            Box::new(rebound(a)),
        ),
        (
            "caller sees the source rebound",
            &pair.a,
            Box::new(rebound(b)),
        ),
        (
            "source revoked the caller's role",
            &pair.b,
            Box::new(no_ingress(a)),
        ),
        (
            "caller revoked the source's role",
            &pair.a,
            Box::new(no_ingress(b)),
        ),
        ("source lost its own role", &pair.b, Box::new(no_ingress(b))),
        ("caller lost its own role", &pair.a, Box::new(no_ingress(a))),
    ];
    for (case, side, change) in changes {
        edit(side, change);
        assert!(pair.fetch(0).await.is_err(), "{case}");
        restore(side);
        assert!(pair.fetch(0).await.is_ok(), "{case} restored");
    }
    let published: [(&str, Publish<'_>); 4] = [
        (
            "source's hints outgrew the limit",
            Box::new(|| {
                let challenges = (0..200)
                    .map(|i| {
                        let challenge = Challenge {
                            token: format!("t{i}"),
                            key_authorization: "k".repeat(1024),
                        };
                        (
                            IngressHost::parse(format!("h{i}.example.com")).unwrap(),
                            challenge,
                        )
                    })
                    .collect();
                pair.b.exchange.publish(
                    pair.both(),
                    [host()].into(),
                    Public {
                        offers: [(host(), offer(0))].into(),
                        challenges,
                    },
                    [(host(), bundle())].into(),
                );
                // Peers keep the last hints rather than reading a clear.
                assert_eq!(pair.b.exchange.watch().borrow().offers.len(), 1);
            }),
        ),
        (
            "source withdrew the offer",
            Box::new(|| {
                pair.b.exchange.publish(
                    pair.both(),
                    [host()].into(),
                    Public::default(),
                    BTreeMap::new(),
                )
            }),
        ),
        (
            "source no longer lists the caller",
            Box::new(|| {
                pair.b.exchange.publish(
                    [b].into(),
                    [host()].into(),
                    Public {
                        offers: [(host(), offer(0))].into(),
                        challenges: BTreeMap::new(),
                    },
                    [(host(), bundle())].into(),
                )
            }),
        ),
        (
            "caller no longer wants the host",
            Box::new(|| {
                pair.a.exchange.publish(
                    pair.both(),
                    BTreeSet::new(),
                    Public::default(),
                    BTreeMap::new(),
                )
            }),
        ),
    ];
    for (case, change) in published {
        change();
        assert!(pair.fetch(0).await.is_err(), "{case}");
        pair.serve(0);
        pair.want();
        assert!(pair.fetch(0).await.is_ok(), "{case} restored");
    }
    pair.shutdown().await;
}

#[tokio::test]
async fn a_policy_change_discards_offers_from_older_rounds_at_both_ends() {
    let pair = Pair::new().await;
    pair.b
        .local
        .set_certificate_policy(host(), None)
        .await
        .unwrap();
    restore(&pair.b);
    // The source moved on. Its old round is gone even if the offer still looks valid.
    assert!(pair.fetch(0).await.is_err());
    pair.serve(1);
    // The caller has not seen the clear, so the new round is not yet its own.
    assert!(pair.fetch(1).await.is_err());
    pair.a
        .local
        .set_certificate_policy(host(), None)
        .await
        .unwrap();
    restore(&pair.a);
    assert_eq!(*pair.fetch(1).await.unwrap(), **bundle());
    pair.shutdown().await;
}

#[tokio::test]
async fn a_withdrawal_during_the_send_resets_the_stream() {
    let pair = Pair::new().await;
    let ep = endpoint(pair.a.key.clone()).await;
    let addr = EndpointAddr::new(pair.b.key.public()).with_ip_addr(bound(pair.b.router.endpoint()));
    let conn = ep.connect(addr, ALPN).await.unwrap();
    let (mut tx, mut rx) = conn.open_bi().await.unwrap();
    let request = serde_json::to_vec(&Request {
        host: host(),
        offer: offer(0),
    })
    .unwrap();
    tx.write_all(&(request.len() as u32).to_be_bytes())
        .await
        .unwrap();
    tx.write_all(&request).await.unwrap();
    tx.finish().unwrap();
    let mut len = [0; 4];
    rx.read_exact(&mut len).await.unwrap();
    assert_eq!(u32::from_be_bytes(len) as usize, bundle().len());
    pair.b.exchange.publish(
        pair.both(),
        [host()].into(),
        Public::default(),
        BTreeMap::new(),
    );
    assert!(rx.read_to_end(super::MAX_BUNDLE).await.is_err());
    ep.close().await;
    pair.shutdown().await;
}

/// Pretends to be the source: starts a bundle and never completes it.
#[derive(Debug)]
struct Partial {
    started: Mutex<Option<oneshot::Sender<()>>>,
    finish: bool,
}

impl ProtocolHandler for Partial {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let (mut tx, mut rx) = conn.accept_bi().await?;
        let _ = rx.read_to_end(super::MAX_REQUEST + 4).await;
        tx.write_all(&1000u32.to_be_bytes()).await.unwrap();
        tx.write_all(&[7; 10]).await.unwrap();
        if self.finish {
            tx.finish().unwrap();
        }
        if let Some(started) = self.started.lock().unwrap().take() {
            let _ = started.send(());
        }
        conn.closed().await;
        Ok(())
    }
}

#[tokio::test]
async fn an_interrupted_send_yields_no_bytes() {
    for finish in [true, false] {
        let pair = Pair::new().await;
        let (started, rx) = oneshot::channel();
        let fake = Router::builder(endpoint(pair.b.key.clone()).await)
            .accept(
                ALPN,
                Partial {
                    started: Mutex::new(Some(started)),
                    finish,
                },
            )
            .spawn();
        pair.route(bound(fake.endpoint()));
        let error = {
            let mut fetch = std::pin::pin!(pair.fetch(0));
            tokio::select! {
            result = &mut fetch => result.unwrap_err(),
            _ = rx => {
                if !finish {
                    // A stalled source loses the caller's trust mid-send.
                    edit(&pair.a, without(pair.b.row.id));
                }
                fetch.await.unwrap_err()
            }
            }
        };
        if !finish {
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }
        fake.shutdown().await.unwrap();
        pair.shutdown().await;
    }
}
