use std::collections::BTreeMap;

use super::*;
use crate::{CertificateAvailability, CertificateHost};

fn certificate(host: &str, status: CertificateAvailability) -> Row {
    Row::Certificate(CertificateObservation {
        hostname: CertificateHost::parse(host).unwrap(),
        status,
        last_error: None,
        backoff: None,
        via_proxy: false,
    })
}

fn entry() -> MachineId {
    MachineId::random()
}

fn rows(ops: Vec<RowOp>) -> RuntimeChange {
    RuntimeChange::Rows {
        ops,
        at: "2026-11-30T07:00:00Z".into(),
    }
}

fn incomplete(key: &str) -> RowOp {
    RowOp::Incomplete {
        kind: RowKind::Certificate,
        key: key.into(),
    }
}

fn del(key: &str) -> RowOp {
    RowOp::Del {
        kind: RowKind::Certificate,
        key: key.into(),
    }
}

#[test]
fn a_live_put_equal_to_the_current_row_changes_nothing() {
    let mut fold = RuntimeRows::new();
    let row = certificate("a.example.com", CertificateAvailability::Available);
    fold.apply(RuntimeChange::Snapshot { entry: entry() })
        .unwrap();
    fold.apply(rows(vec![RowOp::Put(row.clone())])).unwrap();
    assert_eq!(
        fold.apply(RuntimeChange::Ready).unwrap(),
        vec![RowOp::Put(row.clone())]
    );
    assert!(fold.apply(rows(vec![RowOp::Put(row)])).unwrap().is_empty());
}

#[test]
fn rows_stay_visible_through_a_reconnect_and_only_changes_come_out() {
    let mut fold = RuntimeRows::new();
    let kept = certificate("kept.example.com", CertificateAvailability::Available);
    let changed = certificate("changed.example.com", CertificateAvailability::Pending);
    let gone = certificate("gone.example.com", CertificateAvailability::Available);
    fold.apply(RuntimeChange::Snapshot { entry: entry() })
        .unwrap();
    fold.apply(rows(vec![
        RowOp::Put(kept.clone()),
        RowOp::Put(changed),
        RowOp::Put(gone),
    ]))
    .unwrap();
    fold.apply(RuntimeChange::Ready).unwrap();

    fold.apply(RuntimeChange::Snapshot { entry: entry() })
        .unwrap();
    assert_eq!(fold.view().certificates().count(), 3);
    let now_available = certificate("changed.example.com", CertificateAvailability::Available);
    fold.apply(rows(vec![
        RowOp::Put(kept),
        RowOp::Put(now_available.clone()),
    ]))
    .unwrap();
    assert_eq!(fold.view().certificates().count(), 3);
    let ops = fold.apply(RuntimeChange::Ready).unwrap();
    assert_eq!(
        ops,
        vec![del("gone.example.com"), RowOp::Put(now_available)]
    );
}

#[test]
fn an_incomplete_row_keeps_its_last_good_row_across_a_reconnect() {
    let mut fold = RuntimeRows::new();
    let good = certificate("a.example.com", CertificateAvailability::Available);
    fold.apply(RuntimeChange::Snapshot { entry: entry() })
        .unwrap();
    fold.apply(rows(vec![RowOp::Put(good.clone())])).unwrap();
    fold.apply(RuntimeChange::Ready).unwrap();

    fold.apply(RuntimeChange::Snapshot { entry: entry() })
        .unwrap();
    fold.apply(rows(vec![incomplete("a.example.com")])).unwrap();
    assert_eq!(
        fold.apply(RuntimeChange::Ready).unwrap(),
        vec![incomplete("a.example.com")]
    );
    assert_eq!(
        fold.view()
            .certificates()
            .cloned()
            .map(Row::Certificate)
            .collect::<Vec<_>>(),
        vec![good]
    );
    assert_eq!(
        fold.view()
            .incomplete(RowKind::Certificate)
            .collect::<Vec<_>>(),
        vec!["a.example.com"]
    );
}

#[test]
fn rows_before_any_snapshot_are_refused() {
    let mut fold = RuntimeRows::new();
    assert_eq!(
        fold.apply(rows(Vec::new())),
        Err(RowsError::RowsBeforeSnapshot)
    );
    assert_eq!(
        fold.apply(RuntimeChange::Ready),
        Err(RowsError::ReadyWithoutSnapshot)
    );
}

#[test]
fn the_wire_shape_is_flat() {
    let op = RowOp::Put(certificate(
        "a.example.com",
        CertificateAvailability::Pending,
    ));
    let json = serde_json::to_value(&op).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"op": "put", "kind": "certificate", "row": {
            "hostname": "a.example.com", "status": "pending", "last_error": null, "backoff": null, "via_proxy": false
        }})
    );
    assert_eq!(serde_json::from_value::<RowOp>(json).unwrap(), op);
    let change = RuntimeChange::Rows {
        ops: vec![del("a.example.com")],
        at: "2026-11-30T07:00:00Z".into(),
    };
    let json = serde_json::to_value(&change).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"t": "rows", "at": "2026-11-30T07:00:00Z", "ops": [
            {"op": "del", "kind": "certificate", "key": "a.example.com"}
        ]})
    );
    assert_eq!(
        serde_json::from_value::<RuntimeChange>(json).unwrap(),
        change
    );
}

/// A table as a source holds it: each key's decoded row, or none while it won't decode.
type Source = BTreeMap<String, Option<CertificateAvailability>>;

/// What a reader holds when it applies the fold's returned ops to a plain map.
type Mirror = BTreeMap<String, (Option<Row>, bool)>;

fn mirror_apply(mirror: &mut Mirror, op: &RowOp) {
    match op {
        RowOp::Put(row) => {
            mirror.insert(row.key(), (Some(row.clone()), false));
        }
        RowOp::Del { key, .. } => {
            mirror.remove(key);
        }
        RowOp::Incomplete { key, .. } => {
            mirror.entry(key.clone()).or_insert((None, false)).1 = true;
        }
    }
}

fn host(key: u64) -> String {
    format!("h{key}.example.com")
}

fn source_ops(source: &Source) -> Vec<RowOp> {
    source
        .iter()
        .map(|(key, status)| match status {
            Some(status) => RowOp::Put(certificate(key, status.clone())),
            None => incomplete(key),
        })
        .collect()
}

/// xorshift64, so the walk is reproducible without a dependency.
struct Walk(u64);

impl Walk {
    fn next(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

/// Random writes, live streams, cut snapshots and reconnects. After every batch a
/// reader's mirror of the returned ops equals the fold's view, and after every live
/// batch and every completed snapshot the view's rows equal the source's decoded rows,
/// with each undecodable key keeping the last good row the reader saw.
#[test]
fn a_reader_converges_on_the_source_through_any_walk() {
    const STATUSES: [CertificateAvailability; 3] = [
        CertificateAvailability::Available,
        CertificateAvailability::Pending,
        CertificateAvailability::Failure,
    ];
    for seed in 1..=400_u64 {
        let mut walk = Walk(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut source = Source::new();
        let mut fold = RuntimeRows::new();
        let mut mirror = Mirror::new();
        let mut last_good: BTreeMap<String, Row> = BTreeMap::new();
        let mut live = false;
        for _ in 0..60 {
            let mut changed = Vec::new();
            for _ in 0..=walk.next(3) {
                let key = host(walk.next(6));
                match walk.next(4) {
                    0 => {
                        if source.remove(&key).is_some() {
                            changed.push(del(&key));
                        }
                    }
                    1 => {
                        source.insert(key.clone(), None);
                        changed.push(incomplete(&key));
                    }
                    _ => {
                        let status = STATUSES.get(walk.next(3) as usize).unwrap().clone();
                        source.insert(key.clone(), Some(status.clone()));
                        changed.push(RowOp::Put(certificate(&key, status)));
                    }
                }
            }
            let emitted = match (live, walk.next(5)) {
                (true, 0..=3) => {
                    // The reader sees each op in turn: a put is its new last good row,
                    // a delete ends it, an incomplete leaves it.
                    for op in &changed {
                        match op {
                            RowOp::Put(row) => {
                                last_good.insert(row.key(), row.clone());
                            }
                            RowOp::Del { key, .. } => {
                                last_good.remove(key);
                            }
                            RowOp::Incomplete { .. } => {}
                        }
                    }
                    fold.apply(rows(changed)).unwrap()
                }
                (_, 4) if fold.ready() => {
                    // A snapshot cut short by a reconnect, then a full one.
                    fold.apply(RuntimeChange::Snapshot { entry: entry() })
                        .unwrap();
                    let partial: Vec<_> = source_ops(&source).into_iter().take(2).collect();
                    assert!(fold.apply(rows(partial)).unwrap().is_empty());
                    live = false;
                    Vec::new()
                }
                _ => {
                    last_good.retain(|key, _| source.contains_key(key));
                    for (key, status) in &source {
                        if let Some(status) = status {
                            last_good.insert(key.clone(), certificate(key, status.clone()));
                        }
                    }
                    let mut emitted = fold
                        .apply(RuntimeChange::Snapshot { entry: entry() })
                        .unwrap();
                    emitted.extend(fold.apply(rows(source_ops(&source))).unwrap());
                    emitted.extend(fold.apply(RuntimeChange::Ready).unwrap());
                    live = true;
                    emitted
                }
            };
            for op in &emitted {
                mirror_apply(&mut mirror, op);
            }
            let view: Mirror = fold
                .view()
                .keys(RowKind::Certificate)
                .map(|key| {
                    let row = fold
                        .view()
                        .certificates()
                        .find(|row| row.hostname.as_str() == key)
                        .cloned()
                        .map(Row::Certificate);
                    let incomplete = fold
                        .view()
                        .incomplete(RowKind::Certificate)
                        .any(|marked| marked == key);
                    (key.to_owned(), (row, incomplete))
                })
                .collect();
            assert_eq!(
                mirror, view,
                "seed {seed}: the mirror diverged from the view"
            );
            if !live {
                continue;
            }
            assert_eq!(
                view.keys().collect::<Vec<_>>(),
                source.keys().collect::<Vec<_>>(),
                "seed {seed}: keys diverged from the source"
            );
            for (key, status) in &source {
                let (row, incomplete) = view.get(key).unwrap();
                match status {
                    Some(status) => {
                        let expected = certificate(key, status.clone());
                        assert_eq!((row, *incomplete), (&Some(expected), false), "seed {seed}");
                    }
                    None => {
                        assert!(*incomplete, "seed {seed}: {key} should read incomplete");
                        assert_eq!(
                            row.as_ref(),
                            last_good.get(key),
                            "seed {seed}: {key} lost its last good row"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_slow_reader_gets_each_keys_newest_state() {
    let mut outbox = RuntimeOutbox::default();
    let first = certificate("a.example.com", CertificateAvailability::Pending);
    let second = certificate("a.example.com", CertificateAvailability::Available);
    outbox.push([
        RowOp::Put(first),
        RowOp::Put(second.clone()),
        incomplete("a.example.com"),
        incomplete("a.example.com"),
    ]);
    outbox.push([del("b.example.com"), incomplete("b.example.com")]);
    assert_eq!(
        outbox.take(),
        vec![
            RowOp::Put(second),
            incomplete("a.example.com"),
            del("b.example.com"),
            incomplete("b.example.com")
        ]
    );
    assert!(outbox.is_empty());
}
