//! A targeted call goes over this client's own connection to that exact Machine, and
//! nowhere else: not through the entry, not to another ID, not again after a refusal.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use ployz_core::{
    ListMachinesRequest, MachineId, MachineList, MachineTarget, ONE_TARGET_BINARY_HEADER,
    ONE_TARGET_HEADER, OpaquePayload, RpcError, RpcErrorCode, RpcResponse, op,
};
use tonic::transport::Channel;

use super::{Call, Client, Peer, Reply, Routes, connect_one, fan_out, routes::LISTED_DIAL_CAP};
use crate::{
    connect::test_support,
    context::{Connection, ConnectionSource},
    transport::{BoxProxyStream, ConnectError, Connector},
};

fn id(hex: char) -> MachineId {
    MachineId::parse(hex.to_string().repeat(32)).unwrap()
}

fn connection(machine: MachineId) -> Connection {
    Connection::unix(format!("/fleet/{machine}.sock"))
        .unwrap()
        .with_machine_id(machine)
}

/// How a fake Machine answers a call other than its confirmation.
#[derive(Clone, Copy)]
enum Answer {
    Lists,
    Refuses,
    /// Drops the first call, then lists.
    DropsOnce,
}

/// Every call a fake Machine got after its confirmation: which Machine, and whether the
/// request still named a target, which a direct call never does.
type Log = Arc<Mutex<Vec<(MachineId, bool)>>>;

/// Fake Machines dialled by the Machine ID their connection names, counting each dial.
struct Fleet {
    channels: BTreeMap<MachineId, Channel>,
    dials: Mutex<Vec<MachineId>>,
    /// The Machine whose connection carried each tunnel, and the address it asked for.
    proxies: Mutex<Vec<(MachineId, String)>>,
    /// Machines that refuse a tunnel to this client, as one without Full scope there does.
    refuse_proxy: Vec<MachineId>,
    hanging: Mutex<Vec<MachineId>>,
}

#[tonic::async_trait]
impl Connector for Fleet {
    async fn connect(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        let machine = *connection.machine_id().unwrap();
        self.dials.lock().unwrap().push(machine);
        let hanging = self.hanging.lock().unwrap().contains(&machine);
        match self.channels.get(&machine) {
            Some(channel) if !hanging => Ok(channel.clone()),
            _ => std::future::pending().await,
        }
    }

    async fn dial_proxy(
        &self,
        connection: &Connection,
        _: &str,
        address: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        let machine = *connection.machine_id().unwrap();
        self.proxies
            .lock()
            .unwrap()
            .push((machine, address.to_owned()));
        if self.refuse_proxy.contains(&machine) {
            return Err(ConnectError::TunnelNeedsFull);
        }
        Ok(Box::new(tokio::io::duplex(64).0))
    }
}

impl Fleet {
    fn dials_of(&self, machine: MachineId) -> usize {
        self.dials
            .lock()
            .unwrap()
            .iter()
            .filter(|dialled| **dialled == machine)
            .count()
    }
}

/// `machines` as fake Machines, each answering as told and describing itself as the ID it
/// is listed under unless `describes` says otherwise.
async fn fleet(
    machines: &[(MachineId, Answer)],
    describes: &[(MachineId, MachineId)],
) -> (Arc<Fleet>, Log) {
    let log = Log::default();
    let mut channels = BTreeMap::new();
    for &(machine, answer) in machines {
        let log = log.clone();
        let dropped = Arc::new(AtomicU32::new(0));
        let described = describes
            .iter()
            .find(|(listed, _)| *listed == machine)
            .map_or(machine, |(_, actual)| *actual);
        let channel = test_support::machine_channel(
            described,
            move |request: tonic::Request<OpaquePayload>| {
                let carried = request.metadata().get(ONE_TARGET_HEADER).is_some()
                    || request
                        .metadata()
                        .get_bin(ONE_TARGET_BINARY_HEADER)
                        .is_some();
                log.lock().unwrap().push((machine, carried));
                let dropped = dropped.clone();
                async move {
                    let response = match answer {
                        Answer::Refuses => RpcResponse::from(RpcError::unauthenticated(
                            "this Device may not list Servers here",
                        )),
                        Answer::DropsOnce if dropped.fetch_add(1, Ordering::SeqCst) == 0 => {
                            return Err(tonic::Status::unavailable("connection reset"));
                        }
                        Answer::Lists | Answer::DropsOnce => RpcResponse::from(MachineList {
                            enrollment: None,
                            machines: Vec::new(),
                        }),
                    };
                    Ok(tonic::Response::new(response.encode().unwrap()))
                }
            },
        )
        .await;
        channels.insert(machine, channel);
    }
    let fleet = Arc::new(Fleet {
        channels,
        dials: Mutex::default(),
        proxies: Mutex::default(),
        refuse_proxy: Vec::new(),
        hanging: Mutex::default(),
    });
    (fleet, log)
}

/// A client entering by `entry`, holding a route to each of `routes`.
async fn client(fleet: &Arc<Fleet>, entry: MachineId, routes: &[MachineId]) -> Client {
    let connector: Arc<dyn Connector> = fleet.clone();
    connect_one(
        &connection(entry),
        &ConnectionSource::Direct,
        &connector,
        false,
        None,
    )
    .await
    .unwrap()
    .with_routes(Routes::chosen(
        routes.iter().copied().map(connection).collect(),
        false,
    ))
}

async fn list(client: &Client, target: &str) -> Result<MachineList, ConnectError> {
    client
        .clone()
        .call::<op::ListMachines>(
            ListMachinesRequest::default(),
            Call::read().to(&MachineTarget::parse(target).unwrap()),
        )
        .await
}

#[tokio::test]
async fn a_direct_denial_stays_denied_and_nothing_reaches_the_entry() {
    let (a, b) = (id('a'), id('b'));
    let (fleet, log) = fleet(&[(a, Answer::Lists), (b, Answer::Refuses)], &[]).await;
    let client = client(&fleet, a, &[a, b]).await;

    let refused = list(&client, b.as_str()).await.unwrap_err();

    assert!(
        matches!(&refused, ConnectError::Remote(error) if error.code == RpcErrorCode::Unauthenticated),
        "{refused:?}"
    );
    assert_eq!(
        *log.lock().unwrap(),
        [(b, false)],
        "B alone got it, once, naming no target"
    );
    assert_eq!(fleet.dials_of(a), 1, "only the entry's own dial");
}

#[tokio::test]
async fn a_name_or_an_unrouted_id_is_refused_before_anything_is_sent() {
    let (a, b, c) = (id('a'), id('b'), id('c'));
    let (fleet, log) = fleet(&[(a, Answer::Lists), (b, Answer::Lists)], &[]).await;
    let named = Routes::chosen(vec![connection(b).with_name("machine-b")], false);
    let client = client(&fleet, a, &[]).await.with_routes(named);

    for (target, shown) in [
        ("machine-b", None),
        (c.as_str(), Some(c)),
        (&b.as_str().to_uppercase(), None),
    ] {
        let refused = list(&client, target).await.unwrap_err();
        assert!(
            matches!(&refused, ConnectError::NoRoute { target: named } if *named == shown),
            "{target}: {refused:?}"
        );
        let refused = crate::transport::rpc_error(refused);
        assert!(refused.never_reached(), "{refused:?}");
    }
    assert!(log.lock().unwrap().is_empty());
    assert_eq!(fleet.dials_of(b), 0);
}

#[tokio::test]
async fn a_route_is_dialled_once_and_only_to_the_machine_it_names() {
    let (a, b, c, d) = (id('a'), id('b'), id('c'), id('d'));
    let (fleet, log) = fleet(
        &[(a, Answer::Lists), (b, Answer::Lists), (c, Answer::Lists)],
        &[(c, d)],
    )
    .await;
    let client = client(&fleet, a, &[b, c]).await;

    list(&client, b.as_str()).await.unwrap();
    list(&client.clone(), b.as_str()).await.unwrap();
    let swapped = list(&client, c.as_str()).await.unwrap_err();

    assert_eq!(fleet.dials_of(b), 1, "both calls reuse B's connection");
    assert!(
        matches!(swapped, ConnectError::IdentityMismatch { expected, actual } if expected == c && actual == d),
        "{swapped:?}"
    );
    assert_eq!(*log.lock().unwrap(), [(b, false), (b, false)]);
}

#[tokio::test(start_paused = true)]
async fn a_retried_read_redials_its_own_target_never_the_entry() {
    let (a, b) = (id('a'), id('b'));
    let (fleet, log) = fleet(&[(a, Answer::Lists), (b, Answer::DropsOnce)], &[]).await;
    let client = client(&fleet, a, &[b]).await;

    list(&client, b.as_str()).await.unwrap();

    assert_eq!(*log.lock().unwrap(), [(b, false), (b, false)]);
    assert_eq!(fleet.dials_of(b), 2, "the retry dialled B again");
    assert_eq!(fleet.dials_of(a), 1, "and left the entry alone");
}

#[tokio::test(start_paused = true)]
async fn the_next_shared_call_reopens_only_the_route_whose_stream_closed() {
    let (a, b) = (id('a'), id('b'));
    let (fleet, log) = fleet(&[(a, Answer::Lists), (b, Answer::Lists)], &[]).await;
    let client = client(&fleet, a, &[b]).await;
    let target = MachineTarget::from(&b);
    let route = client.routed(Some(&target)).await.unwrap().unwrap();
    let (socket, silent) = tokio::io::duplex(64 * 1024);
    let channel = crate::transport::connect_stream(socket, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    drop(silent);
    let mut rpc = ployz_core::MachineRpcClient::new(channel.clone());
    let request = op::DescribeContract::into_request(ployz_core::DescribeContractRequest {})
        .encode()
        .unwrap();
    rpc.describe_contract(request).await.unwrap_err();
    route.session.share(channel);

    let call = || {
        client.call_shared::<op::ListMachines>(
            ListMachinesRequest::default(),
            Call::once().to(&target),
        )
    };
    let failure = crate::transport::rpc_error(call().await.unwrap_err());
    assert!(log.lock().unwrap().is_empty(), "a once call was retried");
    call().await.unwrap();
    assert!(failure.never_reached(), "{failure:?}");
    assert!(
        !crate::transport::on_closed_session(&failure),
        "the entry still works"
    );
    assert_eq!(*log.lock().unwrap(), [(b, false)]);
    assert_eq!(fleet.dials_of(a), 1);
}

#[tokio::test]
async fn one_named_failure_stands_among_successful_reads() {
    let (a, b, c, d) = (id('a'), id('b'), id('c'), id('d'));
    let (fleet, log) = fleet(
        &[(a, Answer::Lists), (b, Answer::Lists), (c, Answer::Refuses)],
        &[],
    )
    .await;
    let client = client(&fleet, a, &[b, c]).await;

    let read = fan_out([a, b, c, d], |machine| {
        let client = client.clone();
        async move {
            list(&client, machine.as_str())
                .await
                .map(Some)
                .map_err(crate::transport::rpc_error)
        }
    })
    .await;

    let answered: Vec<_> = read
        .successes
        .iter()
        .map(|success| success.machine_id)
        .collect();
    assert_eq!(answered, [a, b]);
    let failed: BTreeMap<_, _> = read
        .failures
        .iter()
        .map(|failure| (failure.machine_id, failure.error.code.clone()))
        .collect();
    assert_eq!(
        failed,
        BTreeMap::from([
            (c, RpcErrorCode::Unauthenticated),
            (d, RpcErrorCode::Unavailable),
        ])
    );
    assert!(read.omissions.is_empty());
    let mut got = log.lock().unwrap().clone();
    got.sort();
    assert_eq!(got, [(a, false), (b, false), (c, false)]);
}

/// A Server this client holds no route to is unchecked, never read as dead.
#[tokio::test]
async fn an_unrouted_server_is_never_read_as_dead() {
    let (a, b) = (id('a'), id('b'));
    let (fleet, _log) = fleet(&[(a, Answer::Lists)], &[]).await;
    let client = client(&fleet, a, &[]).await;
    let observed = super::tests::machine('b');
    assert_eq!(observed.machine.id, b);

    let reply = client.reply(&observed).await;

    assert!(
        matches!(reply, Err(ref error) if error.code == RpcErrorCode::Unavailable),
        "{reply:?}"
    );
    assert!(!matches!(reply, Ok(Reply::Dead)));
}

/// A stream to a Server this client can't reach fails as a missing route or dial does,
/// `Unavailable` and never reached, while a Server that shows the wrong identity is denied.
#[tokio::test]
async fn a_stream_with_no_route_is_unavailable_and_a_denial_stays_denied() {
    let (a, b, c, d) = (id('a'), id('b'), id('c'), id('d'));
    let (fleet, log) = fleet(&[(a, Answer::Lists), (c, Answer::Lists)], &[(c, d)]).await;
    let client = client(&fleet, a, &[c]).await;
    let stream = |target: MachineId| {
        let client = client.clone();
        async move {
            client
                .runtime_changes(
                    ployz_core::RuntimeChangesRequest::default(),
                    Some(&MachineTarget::from(&target)),
                )
                .await
                .map(drop)
                .unwrap_err()
        }
    };

    let unrouted = stream(b).await;
    assert_eq!(unrouted.code, RpcErrorCode::Unavailable, "{unrouted:?}");
    assert!(unrouted.never_reached(), "{unrouted:?}");

    let swapped = stream(c).await;
    assert_eq!(swapped.code, RpcErrorCode::Unauthenticated, "{swapped:?}");
    assert!(log.lock().unwrap().is_empty(), "nothing was sent");
}

/// A tunnel to a container goes on its owner's own connection: the entry's route and scope
/// never stand in for another Server, a missing or swapped route sends nothing, and the
/// owner's refusal stays its own.
#[tokio::test]
async fn a_tunnel_goes_only_on_its_owners_connection() {
    let (a, b, c, d, e) = (id('a'), id('b'), id('c'), id('d'), id('e'));
    let (fleet, log) = fleet(
        &[
            (a, Answer::Lists),
            (b, Answer::Lists),
            (d, Answer::Lists),
            (e, Answer::Lists),
        ],
        &[(d, c)],
    )
    .await;
    let mut fleet = Arc::into_inner(fleet).unwrap();
    fleet.refuse_proxy = vec![e];
    let fleet = Arc::new(fleet);
    let client = client(&fleet, a, &[b, d, e]).await;
    let proxies = || std::mem::take(&mut *fleet.proxies.lock().unwrap());

    list(&client, b.as_str()).await.unwrap();
    client.dial_proxy(&b, "tcp", "10.0.0.2:80").await.unwrap();
    client
        .clone()
        .dial_proxy(&b, "tcp", "10.0.0.2:80")
        .await
        .unwrap();
    assert_eq!(
        proxies(),
        [(b, "10.0.0.2:80".into()), (b, "10.0.0.2:80".into())]
    );
    assert_eq!(
        fleet.dials_of(b),
        1,
        "both tunnels reuse B's held connection"
    );

    client.dial_proxy(&a, "tcp", "10.0.0.1:80").await.unwrap();
    assert_eq!(
        proxies(),
        [(a, "10.0.0.1:80".into())],
        "the entry's own tunnel"
    );

    let unrouted = client.dial_proxy(&c, "tcp", "10.0.0.3:80").await.map(drop);
    assert!(
        matches!(&unrouted, Err(ConnectError::NoRoute { target }) if *target == Some(c)),
        "{unrouted:?}"
    );
    let swapped = client.dial_proxy(&d, "tcp", "10.0.0.4:80").await.map(drop);
    assert!(
        matches!(swapped, Err(ConnectError::IdentityMismatch { expected, actual }) if expected == d && actual == c),
        "{swapped:?}"
    );
    assert!(
        proxies().is_empty(),
        "no tunnel went out, least of all on the entry"
    );

    let denied = client.dial_proxy(&e, "tcp", "10.0.0.5:80").await.map(drop);
    assert!(
        matches!(denied, Err(ConnectError::TunnelNeedsFull)),
        "{denied:?}"
    );
    assert_eq!(
        proxies(),
        [(e, "10.0.0.5:80".into())],
        "E's refusal, not retried elsewhere"
    );
    assert_eq!(fleet.dials_of(a), 1, "only the entry's own dial");
    assert_eq!(*log.lock().unwrap(), [(b, false)]);
}

#[tokio::test(start_paused = true)]
async fn an_unreachable_listed_server_is_unanswered_by_the_listed_cap_for_its_miss_window() {
    let (a, b) = (id('a'), id('b'));
    let (fleet, _log) = fleet(&[(a, Answer::Lists), (b, Answer::Lists)], &[]).await;
    fleet.hanging.lock().unwrap().push(b);
    let entered = client(&fleet, a, &[]).await;
    let listed = Peer {
        machine_id: b,
        name: ployz_core::MachineName::parse("machine-b").unwrap(),
        identity: ployz_core::ManagementIdentity::from_bytes([0xb; 32]),
        addresses: Vec::new(),
    };
    let client = entered
        .clone()
        .with_routes(entered.routes().from_directory(&[listed], [9; 32]));

    let started = tokio::time::Instant::now();
    let first = tokio::time::timeout(
        crate::transport::TARGET_RPC_TIMEOUT,
        list(&client, b.as_str()),
    )
    .await
    .expect("an unreachable listed Server held the call to the target's whole budget");
    assert_eq!(started.elapsed(), LISTED_DIAL_CAP);
    let first = first.unwrap_err();
    assert!(matches!(first, ConnectError::ListedUnanswered), "{first:?}");
    let first = crate::transport::rpc_error(first);
    assert!(
        !first.timed_out() && first.never_reached(),
        "a restart wait gives up on a timeout but waits out an unreached Server: {first:?}"
    );

    let again = tokio::time::Instant::now();
    list(&client, b.as_str()).await.unwrap_err();
    assert_eq!(
        again.elapsed(),
        std::time::Duration::ZERO,
        "the next call waited again"
    );
    assert_eq!(fleet.dials_of(b), 1);

    tokio::time::sleep(super::routes::LISTED_MISS_WINDOW).await;
    fleet.hanging.lock().unwrap().clear();
    list(&client, b.as_str())
        .await
        .expect("a Server that answers again stays unreachable past its miss window");
    assert_eq!(fleet.dials_of(b), 2);
}

#[tokio::test(start_paused = true)]
async fn a_waiting_call_reaches_a_listed_server_once_it_answers_again() {
    let (a, b) = (id('a'), id('b'));
    let (fleet, _log) = fleet(&[(a, Answer::Lists), (b, Answer::Lists)], &[]).await;
    fleet.hanging.lock().unwrap().push(b);
    let entered = client(&fleet, a, &[]).await;
    let listed = Peer {
        machine_id: b,
        name: ployz_core::MachineName::parse("machine-b").unwrap(),
        identity: ployz_core::ManagementIdentity::from_bytes([0xb; 32]),
        addresses: Vec::new(),
    };
    let client = entered
        .clone()
        .with_routes(entered.routes().from_directory(&[listed], [9; 32]));
    list(&client, b.as_str()).await.unwrap_err();

    let back = Arc::clone(&fleet);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        back.hanging.lock().unwrap().clear();
    });
    let target = MachineTarget::from(&b);
    client
        .clone()
        .call::<op::ListMachines>(
            ListMachinesRequest::default(),
            Call::read()
                .to(&target)
                .waiting(super::Wait::of(std::time::Duration::from_secs(30))),
        )
        .await
        .expect("the restarted Server never got another dial");
}
