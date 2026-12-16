use std::collections::BTreeMap;
use std::sync::Mutex;

use ployz_core::authority::RuleId;
use ployz_core::{
    DockerVolumeName, MachineRpcServer, OpaquePayload, PreviewsHeld, RpcRequestBody, VolumeRemoved,
};
use ployz_testkit::fake_machine::{Fake, FakeMachine, reply};
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Request, Response, Status, transport::Server};

use super::*;
use crate::sdk::test_support::{self as support, DeployService};

/// Machines that hold previews open, answer a Close by forgetting the preview, and keep
/// Volumes of another driver.
#[derive(Clone, Default)]
struct Held {
    open: Arc<Mutex<BTreeMap<MachineId, Vec<Namespace>>>>,
    closing: Arc<Mutex<BTreeMap<MachineId, Vec<Namespace>>>>,
    closed: Arc<Mutex<Vec<(MachineId, Namespace)>>>,
    removed: Arc<Mutex<Vec<(MachineId, DockerVolumeName)>>>,
    kept: Vec<DockerVolumeName>,
}

/// One Server of the Cluster, answering on its own socket as `this`.
struct Previews {
    this: MachineId,
    cluster: DeployService,
    held: Held,
}

#[tonic::async_trait]
impl FakeMachine for Previews {
    async fn describe_contract(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.cluster.describe_contract(request).await
    }

    async fn list_machines(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.cluster.list_machines(request).await
    }

    async fn inspect(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.cluster.inspect(request).await
    }

    async fn list_previews(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine = self.this;
        let open = self.held.open.lock().unwrap().get(&machine).cloned();
        let closing = self.held.closing.lock().unwrap().get(&machine).cloned();
        reply(PreviewsHeld {
            open: open.unwrap_or_default(),
            closing: closing.unwrap_or_default(),
        })
    }

    async fn close_preview(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine = self.this;
        let RpcRequestBody::ClosePreview(close) =
            request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected close_preview"));
        };
        for held in [&self.held.open, &self.held.closing] {
            if let Some(held) = held.lock().unwrap().get_mut(&machine) {
                held.retain(|namespace| *namespace != close.namespace);
            }
        }
        self.held
            .closed
            .lock()
            .unwrap()
            .push((machine, close.namespace));
        reply(PreviewClosed {
            kept: self.held.kept.clone(),
            ..PreviewClosed::default()
        })
    }

    async fn remove_volume(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine = self.this;
        let RpcRequestBody::RemoveVolume(remove) =
            request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected remove_volume"));
        };
        self.held
            .removed
            .lock()
            .unwrap()
            .push((machine, remove.name));
        reply(VolumeRemoved {})
    }
}

type Serving = tokio::task::JoinHandle<Result<(), tonic::transport::Error>>;

/// A Cluster of `machines`, each holding what `held` says on a socket of its own and
/// reporting Sealing key `sealed` if any, and a connection to each, the entry's first.
async fn serve(
    machines: Vec<MachineObservation>,
    held: Held,
    sealed: Option<ployz_core::SealingPublicKey>,
) -> (Vec<Connection>, Serving) {
    let cluster = DeployService::empty().with_machines(machines.clone());
    let cluster = match sealed {
        Some(key) => cluster.sealed_with(key),
        None => cluster,
    };
    let mut served = tokio::task::JoinSet::new();
    let mut connections = Vec::new();
    for observed in &machines {
        let this = observed.machine.id;
        let previews = Previews {
            this,
            cluster: cluster.answering_as(this),
            held: held.clone(),
        };
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        connections.push(Connection::tcp(tcp.local_addr().unwrap()).with_machine_id(this));
        served.spawn(
            Server::builder()
                .add_service(MachineRpcServer::new(Fake(previews)))
                .serve_with_incoming(TcpListenerStream::new(tcp)),
        );
    }
    let server = tokio::spawn(async move {
        while let Some(ended) = served.join_next().await {
            ended.expect("a fake Server's task panicked")?;
        }
        Ok(())
    });
    (connections, server)
}

/// The Sealing key Cloud recorded for the Organization's Cluster.
fn recorded() -> ployz_core::SealingPublicKey {
    ployz_core::SealingPublicKey::from_bytes([3; 32])
}

/// A Session to [`serve`]'s Cluster, its entry holding the [`recorded`] key, `sealed`, or
/// none, dialled expecting `expect`.
async fn dialled(
    machines: Vec<MachineObservation>,
    held: Held,
    (sealed, expect): (
        Option<ployz_core::SealingPublicKey>,
        Option<crate::connect::ClusterExpectation>,
    ),
) -> (Session, Serving) {
    let (connections, server) = serve(machines, held, sealed).await;
    let connector = Arc::new(SystemConnector::default());
    let session = connect_expecting(connections, connector, expect)
        .await
        .unwrap();
    (session, server)
}

/// A Session to [`serve`]'s Cluster, checked against the key Cloud recorded for it.
async fn cluster(machines: Vec<MachineObservation>, held: Held) -> (Session, Serving) {
    let expect = crate::connect::ClusterExpectation {
        sealing_public_key: recorded(),
        allow_unverified: false,
    };
    dialled(machines, held, (Some(recorded()), Some(expect))).await
}

/// A client of a Session [`cluster`] checked.
fn verified(session: &Session) -> Verified {
    Verified::of(session)
        .unwrap()
        .expect("the dial matched the recorded key")
}

fn preview_on(machine: &MachineObservation, nonce: u8) -> Namespace {
    PreviewNamespace::mint(
        &RuleId::from_bytes([1; 16]),
        &machine.machine.id,
        [nonce; 4],
    )
    .namespace()
    .clone()
}

fn volume(machine: &MachineObservation, name: String) -> DockerVolumeId {
    DockerVolumeId {
        machine_id: machine.machine.id,
        name: DockerVolumeName::parse(name).unwrap(),
    }
}

#[tokio::test]
async fn a_sweep_closes_only_the_previews_the_store_does_not_hold_open() {
    let (a, b) = (support::machine('a', "one"), support::machine('b', "two"));
    let (open, closed, unknown) = (preview_on(&a, 1), preview_on(&a, 2), preview_on(&b, 3));
    let held = Held::default();
    held.open.lock().unwrap().extend([
        (a.machine.id, vec![open.clone(), closed.clone()]),
        (b.machine.id, vec![unknown.clone()]),
    ]);
    let (session, server) = cluster(vec![a.clone(), b.clone()], held.clone()).await;
    let client = verified(&session);

    let store_holds = vec![open.clone()];
    let swept = sweep(&client, &[a.clone(), b.clone()], |asked| {
        assert_eq!(asked, [open.clone(), closed.clone(), unknown.clone()]);
        async move { Ok(store_holds) }
    })
    .await
    .unwrap();

    let both = [(a.machine.id, closed), (b.machine.id, unknown)];
    assert_eq!(*held.closed.lock().unwrap(), both);
    assert_eq!(swept.closed.len(), 2, "{swept:?}");
    assert_eq!(
        held.open.lock().unwrap().get(&a.machine.id),
        Some(&vec![open]),
        "the open preview was closed"
    );
    session.close().await;
    server.abort();
}

#[tokio::test]
async fn a_sweep_finishes_a_close_its_server_left_halfway() {
    let machine = support::machine('a', "one");
    let stuck = preview_on(&machine, 1);
    let held = Held::default();
    held.closing
        .lock()
        .unwrap()
        .insert(machine.machine.id, vec![stuck.clone()]);
    let (session, server) = cluster(vec![machine.clone()], held.clone()).await;
    let client = verified(&session);

    let swept = sweep(&client, std::slice::from_ref(&machine), |_| async {
        Ok(Vec::new())
    })
    .await
    .unwrap();

    assert_eq!(*held.closed.lock().unwrap(), [(machine.machine.id, stuck)]);
    assert_eq!(swept.closed.len(), 1, "{swept:?}");
    session.close().await;
    server.abort();
}

#[tokio::test]
async fn a_removed_preview_is_closed_on_its_home_and_its_volumes_reported_from_that_close() {
    let (home, other) = (support::machine('a', "one"), support::machine('b', "two"));
    let namespace = preview_on(&home, 1);
    let held = Held {
        kept: vec![DockerVolumeName::parse(format!("{namespace}_cache")).unwrap()],
        ..Held::default()
    };
    let (session, server) = cluster(vec![home.clone(), other.clone()], held.clone()).await;
    let deletes = vec![
        volume(&home, format!("{namespace}_data")),
        volume(&home, format!("{namespace}_cache")),
        volume(&other, format!("{namespace}_data")),
    ];

    let removals = session.close_preview(&namespace, deletes).await;

    assert_eq!(
        *held.closed.lock().unwrap(),
        [(home.machine.id, namespace.clone())]
    );
    let outcomes: Vec<_> = removals
        .iter()
        .map(|removal| (removal.id.machine_id, &removal.outcome))
        .collect();
    let [data, cache, elsewhere] = outcomes.as_slice() else {
        panic!("one outcome per Volume: {outcomes:?}");
    };
    assert_eq!(*data, (home.machine.id, &VolumeRemovalOutcome::Removed));
    assert!(
        matches!(cache.1, VolumeRemovalOutcome::Failed { .. }),
        "a Volume the Close kept is not removed: {outcomes:?}"
    );
    assert_eq!(
        *elsewhere,
        (other.machine.id, &VolumeRemovalOutcome::Removed)
    );
    let data = DockerVolumeName::parse(format!("{namespace}_data")).unwrap();
    assert_eq!(
        *held.removed.lock().unwrap(),
        [(other.machine.id, data)],
        "only the copy off its home is removed one by one"
    );
    session.close().await;
    server.abort();
}

#[tokio::test]
async fn a_preview_whose_home_left_the_cluster_leaves_its_volumes_to_retry() {
    let (gone, other) = (support::machine('a', "one"), support::machine('b', "two"));
    let namespace = preview_on(&gone, 1);
    let held = Held::default();
    let (session, server) = cluster(vec![other], held.clone()).await;

    let removals = session
        .close_preview(&namespace, vec![volume(&gone, format!("{namespace}_data"))])
        .await;

    assert!(held.closed.lock().unwrap().is_empty());
    let outcomes: Vec<_> = removals.iter().map(|removal| &removal.outcome).collect();
    assert_eq!(outcomes, [&VolumeRemovalOutcome::Omitted]);
    session.close().await;
    server.abort();
}

/// The removal runner closes a preview only through a Session it tied to the Organization's
/// Cluster: one dialled with no Sealing key to expect, or past an entry that shows none,
/// sends no Close and keeps every Volume on the home for a later try.
#[tokio::test]
async fn a_removal_closes_no_preview_through_a_session_it_could_not_tie_to_the_cluster() {
    let home = support::machine('a', "one");
    let namespace = preview_on(&home, 1);
    let unchecked = crate::connect::ClusterExpectation {
        sealing_public_key: recorded(),
        allow_unverified: true,
    };
    for expect in [None, Some(unchecked)] {
        let held = Held::default();
        let (session, server) = dialled(vec![home.clone()], held.clone(), (None, expect)).await;

        let removals = session
            .close_preview(&namespace, vec![volume(&home, format!("{namespace}_data"))])
            .await;

        assert!(held.closed.lock().unwrap().is_empty(), "{expect:?}");
        assert!(held.removed.lock().unwrap().is_empty(), "{expect:?}");
        let outcomes: Vec<_> = removals.iter().map(|removal| &removal.outcome).collect();
        assert!(
            matches!(outcomes.as_slice(), [VolumeRemovalOutcome::Failed { .. }]),
            "{expect:?}: {outcomes:?}"
        );
        session.close().await;
        server.abort();
    }
}

#[test]
fn a_preview_is_placed_only_on_a_server_taking_services_that_can_close_it() {
    let capable = |hex, name| {
        let mut machine = support::machine(hex, name);
        machine.machine.runtime.capabilities = [PREVIEW_HOME_CAPABILITY, CLOSE_PREVIEW_CAPABILITY]
            .into_iter()
            .map(Into::into)
            .collect();
        machine
    };
    let home = capable('a', "one");
    let mut no_services = capable('b', "two");
    no_services.machine.accepts_services = false;
    let mut leaving = capable('c', "three");
    leaving.machine.runtime.leaving = true;
    let mut older = capable('d', "four");
    older
        .machine
        .runtime
        .capabilities
        .retain(|capability| capability != CLOSE_PREVIEW_CAPABILITY);
    let unclaimed = support::machine('e', "five");

    let found = homes(&[home.clone(), no_services, leaving, older, unclaimed]);

    assert_eq!(found, [home.machine.id]);
}

#[tokio::test]
async fn a_sweep_closes_an_unheld_preview_only_on_servers_it_ties_to_the_organization_s_cluster() {
    let machine = support::machine('a', "one");
    let unheld = preview_on(&machine, 1);
    let held = Held::default();
    held.open
        .lock()
        .unwrap()
        .insert(machine.machine.id, vec![unheld.clone()]);
    let key = ployz_store::SealingKey::new(b"test").unwrap();
    let store = Arc::new(ConfigStore::open("sqlite::memory:", key).unwrap());
    let who = Actor::system(ployz_store::OrganizationId::parse("org").unwrap());
    let cluster = recorded();
    let sweep = |connections: Vec<Connection>, expect| {
        close_unheld_previews(Arc::clone(&store), who.clone(), connections, expect)
    };
    // No Sealing key recorded, as for an enrollment candidate; and one recorded, past an
    // entry that shows none, which a dial that allows it still reaches.
    let (keyless, server) = serve(vec![machine.clone()], held.clone(), None).await;
    let unchecked = crate::connect::ClusterExpectation {
        sealing_public_key: cluster,
        allow_unverified: true,
    };
    for expect in [None, Some(unchecked)] {
        let swept = sweep(keyless.clone(), expect).await.unwrap();
        assert!(swept.outcome.unverified, "{expect:?}");
    }
    assert!(held.closed.lock().unwrap().is_empty(), "no Close was sent");
    server.abort();

    let (sealed, server) = serve(vec![machine.clone()], held.clone(), Some(cluster)).await;
    let checked = crate::connect::ClusterExpectation {
        sealing_public_key: cluster,
        allow_unverified: false,
    };
    let swept = sweep(sealed, Some(checked)).await.unwrap();

    assert!(!swept.outcome.unverified);
    assert_eq!(*held.closed.lock().unwrap(), [(machine.machine.id, unheld)]);
    server.abort();
}
