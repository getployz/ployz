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

    // The entry's snapshot sends the last good row it holds, then the mark.
    fold.apply(RuntimeChange::Snapshot { entry: entry() })
        .unwrap();
    fold.apply(rows(vec![
        RowOp::Put(good.clone()),
        incomplete("a.example.com"),
    ]))
    .unwrap();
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
        RowOp::Unrecognized => {}
    }
}

fn held(view: &RuntimeView) -> Mirror {
    view.keys(RowKind::Certificate)
        .map(|key| {
            let row = view
                .certificates()
                .find(|row| row.hostname.as_str() == key)
                .cloned()
                .map(Row::Certificate);
            let incomplete = view
                .incomplete(RowKind::Certificate)
                .any(|marked| marked == key);
            (key.to_owned(), (row, incomplete))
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

/// Random table writes reach an entry that is always subscribed; a reader takes live
/// batches, snapshots cut short and full reconnects. After every message the reader's
/// mirror of the returned ops equals its view, and whenever it is live its view equals
/// the entry's.
#[test]
fn a_reader_converges_on_the_entry_through_any_walk() {
    const STATUSES: [CertificateAvailability; 3] = [
        CertificateAvailability::Available,
        CertificateAvailability::Pending,
        CertificateAvailability::Failure,
    ];
    for seed in 1..=400_u64 {
        let mut walk = Walk(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut entry_rows = RuntimeRows::new();
        entry_rows
            .apply(RuntimeChange::Snapshot { entry: entry() })
            .unwrap();
        entry_rows.apply(RuntimeChange::Ready).unwrap();
        let mut reader = RuntimeRows::new();
        let mut mirror = Mirror::new();
        let mut outbox = RuntimeOutbox::default();
        let mut live = false;
        for _ in 0..60 {
            let mut changed = Vec::new();
            for _ in 0..=walk.next(3) {
                let key = format!("h{}.example.com", walk.next(6));
                changed.push(match walk.next(4) {
                    0 => del(&key),
                    1 => incomplete(&key),
                    _ => {
                        let status = STATUSES.get(walk.next(3) as usize).unwrap().clone();
                        RowOp::Put(certificate(&key, status))
                    }
                });
            }
            outbox.push(&entry_rows.apply(rows(changed)).unwrap());
            let emitted = match (live, walk.next(6)) {
                (true, 0..=2) => reader.apply(rows(outbox.take(entry_rows.view()))).unwrap(),
                (true, 3) => Vec::new(),
                (_, 4) if reader.ready() => {
                    // A snapshot cut short by a reconnect.
                    reader
                        .apply(RuntimeChange::Snapshot { entry: entry() })
                        .unwrap();
                    let partial: Vec<_> = entry_rows
                        .view()
                        .snapshot_ops()
                        .into_iter()
                        .take(2)
                        .collect();
                    assert!(reader.apply(rows(partial)).unwrap().is_empty());
                    live = false;
                    Vec::new()
                }
                _ => {
                    outbox = RuntimeOutbox::default();
                    let mut emitted = reader
                        .apply(RuntimeChange::Snapshot { entry: entry() })
                        .unwrap();
                    emitted.extend(
                        reader
                            .apply(rows(entry_rows.view().snapshot_ops()))
                            .unwrap(),
                    );
                    emitted.extend(reader.apply(RuntimeChange::Ready).unwrap());
                    live = true;
                    emitted
                }
            };
            for op in &emitted {
                mirror_apply(&mut mirror, op);
            }
            assert_eq!(
                mirror,
                held(reader.view()),
                "seed {seed}: the mirror diverged from the view"
            );
            if live && outbox.is_empty() {
                assert_eq!(
                    held(reader.view()),
                    held(entry_rows.view()),
                    "seed {seed}: the reader diverged from the entry"
                );
            }
        }
    }
}

#[test]
fn a_slow_reader_gets_each_keys_newest_state() {
    let mut outbox = RuntimeOutbox::default();
    let first = certificate("a.example.com", CertificateAvailability::Pending);
    let second = certificate("a.example.com", CertificateAvailability::Available);
    let mut entry_rows = RuntimeRows::new();
    entry_rows
        .apply(RuntimeChange::Snapshot { entry: entry() })
        .unwrap();
    entry_rows
        .apply(rows(vec![
            RowOp::Put(certificate(
                "b.example.com",
                CertificateAvailability::Available,
            )),
            RowOp::Put(certificate(
                "c.example.com",
                CertificateAvailability::Pending,
            )),
        ]))
        .unwrap();
    entry_rows.apply(RuntimeChange::Ready).unwrap();
    for ops in [
        vec![RowOp::Put(first), RowOp::Put(second.clone())],
        vec![incomplete("a.example.com"), incomplete("a.example.com")],
        vec![
            del("b.example.com"),
            incomplete("b.example.com"),
            incomplete("c.example.com"),
        ],
    ] {
        outbox.push(&entry_rows.apply(rows(ops)).unwrap());
    }
    assert_eq!(
        outbox.take(entry_rows.view()),
        vec![
            RowOp::Put(second),
            incomplete("a.example.com"),
            del("b.example.com"),
            incomplete("b.example.com"),
            incomplete("c.example.com")
        ]
    );
    assert!(outbox.is_empty());
}
