use std::sync::Arc;

use ployz_core::{
    ContainerId, ContainerKind, ContainerObservation, ContainerRuntimeObservation,
    HealthObservation, Heard, Machine, MachineId, MachineName, MembershipObservation, Namespace,
    ResolvedServiceSpec, Row, RowKind, RowOp, RowsError, RuntimeChange, RuntimeChangesRequest,
    RuntimeRows, ServiceId, ServiceName,
};
use serde_json::json;

use super::{Sample, machine_rows};
use crate::{
    machine::{
        LocalMachineRecord,
        test_support::{ApprovingCluster, approved, founder},
    },
    owners::ViewedMachines,
    runtime_probe,
};

const SERVICE_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const FIRST: &str = "1111111111111111111111111111111111111111111111111111111111111111";

fn container(machine_id: MachineId, display_name: &str) -> ContainerObservation {
    let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
        "service_id": ServiceId::parse(SERVICE_ID).unwrap(),
        "name": ServiceName::parse("api").unwrap(),
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "api:1", "pull_policy": "missing" }
    }))
    .unwrap();
    ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: ContainerId::parse(FIRST).unwrap(),
        display_name: display_name.into(),
        created_at_unix_nanos: 1_700_000_000_000_000_000,
        machine_id,
        namespace: Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec,
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

fn machine_row<'a>(rows: &'a RuntimeRows, id: &MachineId) -> &'a ployz_core::MachineRow {
    rows.view()
        .machines()
        .find(|row| row.machine.id == *id)
        .unwrap()
}

fn cluster() -> (LocalMachineRecord, Machine) {
    let dir = tempfile::tempdir().unwrap();
    let store = founder(dir.path(), "edge");
    let mut record = store.record().clone();
    let mut peer = ApprovingCluster::new(2).admitting;
    peer.subnet = "10.210.2.0/24".parse().unwrap();
    peer.name = MachineName::parse("peer").unwrap();
    let peer = approved(peer);
    record.set_assignments_for_test(vec![record.machine().unwrap().clone(), peer.clone()]);
    (record, peer)
}

fn sample(record: &LocalMachineRecord, peer: &Machine) -> Sample {
    let profiles = ViewedMachines::new(
        vec![record.machine().unwrap().clone(), peer.clone()],
        vec![],
    );
    let heard = runtime_probe::Heard {
        service_paths: Default::default(),
        answered: vec![peer.id],
        unanswered: vec![],
    };
    Sample {
        record: Arc::new(record.clone()),
        ops: machine_rows(record, Some(&profiles), &heard),
        at: super::now(),
    }
}

impl Sample {
    /// Folds this sample as one complete owner snapshot, returning what changed.
    fn changes(&self, rows: &mut RuntimeRows) -> Result<Vec<RowOp>, RowsError> {
        rows.apply(RuntimeChange::Snapshot {
            entry: self.record.id(),
        })?;
        rows.apply(RuntimeChange::Rows {
            ops: self.ops.clone(),
            at: self.at.clone(),
        })?;
        rows.apply(RuntimeChange::Ready)
    }
}

#[test]
fn an_omission_names_only_the_stale_owner_and_keeps_its_last_complete_rows() {
    let (record, peer) = cluster();
    let mut rows = RuntimeRows::new();
    let mut view = ViewedMachines::new(record.assignments().to_vec(), vec![]);
    let read = |view: &ViewedMachines, rows: &mut RuntimeRows| {
        let mut current = sample(&record, &peer);
        super::append_inventory(&mut current.ops, &record, view);
        current.changes(rows).unwrap()
    };
    view.inspect_for_test(record.machine().unwrap(), Some(vec![]));
    read(&view, &mut rows);
    assert_eq!(
        rows.view().incomplete_machines().collect::<Vec<_>>(),
        [peer.id]
    );
    view.inspect_for_test(&peer, Some(vec![container(peer.id, "api")]));
    read(&view, &mut rows);
    assert_eq!(rows.view().incomplete_machines().count(), 0);
    view.inspect_for_test(&peer, None);
    let changes = read(&view, &mut rows);
    assert!(!changes.iter().any(|op| matches!(op, RowOp::Del { .. })));
    assert_eq!(rows.view().containers().next().unwrap().display_name, "api");
    assert_eq!(
        rows.view()
            .incomplete(RowKind::Container)
            .collect::<Vec<_>>(),
        [FIRST]
    );
    assert_eq!(
        rows.view().incomplete_machines().collect::<Vec<_>>(),
        [peer.id]
    );
    view.inspect_for_test(&peer, Some(vec![]));
    let changes = read(&view, &mut rows);
    assert!(changes.contains(&RowOp::Del {
        kind: RowKind::Container,
        key: FIRST.to_owned()
    }));
    assert_eq!(rows.view().incomplete_machines().count(), 0);
}

#[test]
fn a_malformed_profile_restricts_the_assignment_until_repair_or_verified_removal() {
    let (mut record, peer) = cluster();
    let mut rows = RuntimeRows::new();
    let full = sample(&record, &peer);
    full.changes(&mut rows).unwrap();
    assert_eq!(
        machine_row(&rows, &peer.id).membership,
        MembershipObservation::Up
    );
    let malformed = ViewedMachines::new(
        vec![record.machine().unwrap().clone(), peer.clone()],
        vec![peer.id],
    );
    let mut partial = sample(&record, &peer);
    partial.ops = machine_rows(
        &record,
        Some(&malformed),
        &runtime_probe::Heard {
            service_paths: Default::default(),
            answered: vec![peer.id],
            unanswered: vec![],
        },
    );
    let changes = partial.changes(&mut rows).unwrap();
    assert!(!changes.iter().any(|op| matches!(op, RowOp::Del { .. })));
    let row = machine_row(&rows, &peer.id);
    assert!(!row.machine.accepts_services);
    assert!(!row.invites_rpc());
    assert_eq!(
        rows.view().incomplete_machines().collect::<Vec<_>>(),
        [peer.id]
    );
    full.changes(&mut rows).unwrap();
    assert!(machine_row(&rows, &peer.id).invites_rpc());
    record.set_assignments_for_test(vec![record.machine().unwrap().clone()]);
    let changes = sample(&record, &peer).changes(&mut rows).unwrap();
    assert!(changes.contains(&RowOp::Del {
        kind: RowKind::Machine,
        key: peer.id.to_string()
    }));
    assert!(!rows.view().machines().any(|row| row.machine.id == peer.id));
}

#[test]
fn a_stale_snapshot_cannot_grant_a_reassigned_machine_its_old_profile() {
    let (mut record, old) = cluster();
    let snapshot = sample(&record, &old);
    let mut replacement = old.clone();
    replacement.waypost_key = ployz_core::WaypostPublicKey([42; 32]);
    replacement.name = MachineName::parse("replacement").unwrap();
    let replacement = approved(replacement);
    record.set_assignments_for_test(vec![record.machine().unwrap().clone(), replacement.clone()]);
    assert!(!super::same_roster(&snapshot.record, &record));
    let mut rows = RuntimeRows::new();
    sample(&record, &old).changes(&mut rows).unwrap();
    let row = machine_row(&rows, &old.id);
    assert_eq!(row.machine.name, replacement.name);
    assert_eq!(row.machine.join_approval, replacement.join_approval);
    assert_eq!(row.membership, MembershipObservation::Unknown);
    assert!(!row.machine.accepts_builds);
    assert!(rows.view().incomplete_machines().any(|id| id == old.id));
}

#[test]
fn compact_rows_keep_the_signed_join_date_and_a_silent_daemon_is_unknown() {
    let (record, peer) = cluster();
    let profiles = ViewedMachines::new(record.assignments().to_vec(), vec![]);
    let mut sample = sample(&record, &peer);
    sample.ops = machine_rows(
        &record,
        Some(&profiles),
        &runtime_probe::Heard {
            service_paths: Default::default(),
            answered: vec![],
            unanswered: vec![peer.id],
        },
    );
    let mut rows = RuntimeRows::new();
    let compact = RuntimeChangesRequest {
        compact_machines: true,
    }
    .project(sample.changes(&mut rows).unwrap());
    let row = machine_row(&rows, &peer.id);
    assert_eq!(row.machine.join_approval, peer.join_approval);
    assert_eq!(row.heard, Some(Heard::Unanswered));
    assert_eq!(row.membership, MembershipObservation::Unknown);
    assert!(!row.invites_rpc());
    assert!(peer.joined_at().is_some());
    assert!(compact.iter().any(|op| matches!(op, RowOp::Put(Row::Machine(row))
        if row.machine.id == peer.id && row.machine.join_approval.is_none() && row.joined_at() == peer.joined_at())));
}

#[tokio::test]
async fn a_withdrawal_while_the_reader_is_blocked_prevents_a_stale_ready() {
    let (mut record, peer) = cluster();
    let (records, current) = tokio::sync::watch::channel(Arc::new(record.clone()));
    let (_hold, samples) = tokio::sync::watch::channel(Some(Arc::new(sample(&record, &peer))));
    let producer = super::Producer {
        entry: record.id(),
        samples,
    };
    let (sender, mut reader) = tokio::sync::mpsc::channel(1);
    let feed = super::feed(
        &producer,
        current,
        RuntimeChangesRequest::default(),
        &sender,
    );
    tokio::pin!(feed);
    assert!(futures_util::poll!(&mut feed).is_pending());
    let first = reader
        .try_recv()
        .unwrap()
        .unwrap()
        .decode_json::<ployz_core::RuntimeChange>()
        .unwrap();
    assert!(matches!(first, ployz_core::RuntimeChange::Snapshot { .. }));
    assert!(futures_util::poll!(&mut feed).is_pending());
    record.set_assignments_for_test(vec![record.machine().unwrap().clone()]);
    records.send_replace(Arc::new(record));
    let batch = reader
        .try_recv()
        .unwrap()
        .unwrap()
        .decode_json::<ployz_core::RuntimeChange>()
        .unwrap();
    assert!(matches!(batch, ployz_core::RuntimeChange::Rows { .. }));
    assert_eq!(feed.await.unwrap_err().code(), tonic::Code::Unavailable);
    assert!(reader.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn runtime_invitations_and_service_paths_follow_their_own_replies() {
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        time::Duration,
    };

    let (record, peer) = cluster();
    let (_hold, peers) = tokio::sync::watch::channel(vec![runtime_probe::Peer::from(&peer)]);
    let (publish, mut heard) = tokio::sync::watch::channel(runtime_probe::Heard::default());
    let responding = AtomicBool::new(true);
    let services = AtomicBool::new(true);
    let probes = runtime_probe::probe_peers(
        peers,
        publish,
        Duration::from_secs(5),
        Duration::from_secs(1),
        |_| async { responding.load(Ordering::Relaxed) },
        async |gateways| {
            assert_eq!(gateways, [(peer.id, peer.subnet.gateway().0)]);
            vec![(peer.id, services.load(Ordering::Relaxed))]
        },
    );
    let check = async {
        let profiles = ViewedMachines::new(record.assignments().to_vec(), vec![]);
        let mut sample = sample(&record, &peer);
        let mut rows = RuntimeRows::new();
        for (answered, reachable) in [(true, true), (true, false), (false, true)] {
            services.store(reachable, Ordering::Relaxed);
            responding.store(answered, Ordering::Relaxed);
            heard
                .wait_for(|heard| {
                    heard.service_paths.get(&peer.id) == Some(&reachable)
                        && heard.answered.contains(&peer.id) == answered
                })
                .await
                .unwrap();
            sample.ops = machine_rows(&record, Some(&profiles), &heard.borrow_and_update());
            sample.changes(&mut rows).unwrap();
            let row = machine_row(&rows, &peer.id);
            assert_eq!(row.invites_rpc(), answered);
            assert_eq!(row.heard, answered.then_some(Heard::Answered));
        }
    };
    tokio::select! {
        () = probes => panic!("prober stopped"),
        () = check => {}
    }
}

#[tokio::test]
async fn an_interrupted_replacement_never_exposes_only_its_first_page() {
    let (record, peer) = cluster();
    let mut original = sample(&record, &peer);
    original
        .ops
        .push(RowOp::Put(Row::Container(container(peer.id, "old"))));
    let (_records, current) = tokio::sync::watch::channel(Arc::new(record.clone()));
    let (updates, samples) = tokio::sync::watch::channel(Some(Arc::new(original)));
    let producer = super::Producer {
        entry: record.id(),
        samples,
    };
    let (sender, mut reader) = tokio::sync::mpsc::channel(1);
    let serve = super::feed(
        &producer,
        current,
        RuntimeChangesRequest::default(),
        &sender,
    );
    let receive = async {
        let mut rows = RuntimeRows::new();
        while !rows.ready() {
            let item = reader.recv().await.unwrap().unwrap().decode_json().unwrap();
            rows.apply(item).unwrap();
        }
        let mut next = sample(&record, &peer);
        let template = container(peer.id, "new").into_parts();
        next.ops.extend((1..=1400).map(|id| {
            let mut parts = template.clone();
            parts.container_id = ContainerId::parse(format!("{id:064x}")).unwrap();
            RowOp::Put(Row::Container(
                ContainerObservation::try_from(parts).unwrap(),
            ))
        }));
        updates.send_replace(Some(Arc::new(next)));
        let mut pages = 0;
        loop {
            let item = reader.recv().await.unwrap().unwrap().decode_json().unwrap();
            let ready = matches!(item, ployz_core::RuntimeChange::Ready);
            if matches!(item, ployz_core::RuntimeChange::Rows { .. }) {
                pages += 1;
            }
            rows.apply(item).unwrap();
            if ready {
                break;
            }
            assert_eq!(rows.view().containers().count(), 1);
            assert_eq!(rows.view().containers().next().unwrap().display_name, "old");
        }
        assert!(pages > 1);
        assert_eq!(rows.view().containers().count(), 1400);
    };
    tokio::select! {
        () = receive => {}
        result = serve => panic!("delivery ended early: {result:?}"),
    }
}

#[tokio::test]
async fn certificate_rows_carry_the_service_status_and_none_without_a_service() {
    use futures_util::StreamExt;
    use ployz_core::{CertificateAvailability, CertificateHost, CertificateObservation};

    use crate::{
        machine::{LocalMachine, RecordOwner},
        owners::MachineView,
    };

    let dir = tempfile::tempdir().unwrap();
    let local = LocalMachine::new(RecordOwner::spawn(founder(dir.path(), "edge")).unwrap());
    let record = local.record();
    let pending = CertificateObservation {
        hostname: CertificateHost::parse("app.example.com").unwrap(),
        status: CertificateAvailability::Pending,
        last_error: None,
        backoff: None,
        via_proxy: false,
    };
    let (_service, status) = tokio::sync::watch::channel(vec![pending.clone()]);
    for (changes, shown) in [
        (
            super::RuntimeChanges::with_certificates(status),
            vec![pending],
        ),
        (super::RuntimeChanges::default(), vec![]),
    ] {
        let view = MachineView::fixed(ViewedMachines::from_assignments(&record));
        let mut stream = changes
            .subscribe(
                Some(view),
                local.clone(),
                record.id(),
                RuntimeChangesRequest::default(),
            )
            .await
            .unwrap();
        let mut rows = RuntimeRows::new();
        while !rows.ready() {
            let change = stream.next().await.unwrap().unwrap().decode_json().unwrap();
            rows.apply(change).unwrap();
        }
        assert_eq!(
            rows.view().certificates().cloned().collect::<Vec<_>>(),
            shown
        );
    }
}
