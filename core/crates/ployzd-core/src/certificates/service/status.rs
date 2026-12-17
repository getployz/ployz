//! Redacted status per certificate name, as runtime rows carry it. Never key material.

use std::{collections::BTreeMap, time::SystemTime};

use chrono::{DateTime, SecondsFormat, Utc};
use ployz_core::{
    CertificateAvailability, CertificateBackoff, CertificateFailureKind, CertificateHold,
    CertificateHost, CertificateObservation, ClusterRoute, IngressHost,
};

use super::{
    Note, Seen, Service,
    plan::{self, Digest, Target},
};
use crate::machine::SettingConflict;

impl Service {
    pub(super) fn report(
        &self,
        seen: &Seen,
        targets: &BTreeMap<IngressHost, Target>,
        conflicts: &BTreeMap<CertificateHost, SettingConflict>,
        served: Option<&BTreeMap<IngressHost, Digest>>,
        now: SystemTime,
    ) {
        let mut rows: BTreeMap<CertificateHost, CertificateObservation> = BTreeMap::new();
        for (host, conflict) in conflicts {
            rows.insert(
                host.clone(),
                failure(host, None, conflict.to_string(), None),
            );
        }
        for (host, target) in targets {
            let note = self.notes.get(host);
            let serving = served
                .and_then(|served| served.get(host))
                .is_some_and(|fingerprint| {
                    plan::best(self.index.held(&target.name), target, now)
                        .is_some_and(|(kept, _)| kept.fingerprint == *fingerprint)
                });
            let row = if serving {
                CertificateObservation {
                    hostname: target.name.clone(),
                    status: CertificateAvailability::Available,
                    last_error: None,
                    backoff: None,
                    via_proxy: note.and_then(|note| note.route) == Some(ClusterRoute::ViaProxy),
                }
            } else if target.manual.is_none() && seen.tunnel {
                failure(
                    &target.name,
                    None,
                    CertificateHold::TunnelServes.sentence().to_owned(),
                    None,
                )
            } else if let Some(note) = note
                && let Some((kind, reason)) = &note.failure
            {
                failure(&target.name, Some(kind.clone()), reason.clone(), Some(note))
            } else {
                CertificateObservation {
                    hostname: target.name.clone(),
                    status: CertificateAvailability::Pending,
                    last_error: None,
                    backoff: None,
                    via_proxy: false,
                }
            };
            // A wildcard is reported once, available if any hostname under it is served.
            rows.entry(target.name.clone())
                .and_modify(|held| {
                    if row.status == CertificateAvailability::Available {
                        *held = row.clone();
                    }
                })
                .or_insert(row);
        }
        let rows: Vec<_> = rows.into_values().collect();
        self.status.send_if_modified(|current| {
            let changed = *current != rows;
            *current = rows.clone();
            changed
        });
    }
}

fn failure(
    name: &CertificateHost,
    kind: Option<CertificateFailureKind>,
    reason: String,
    note: Option<&Note>,
) -> CertificateObservation {
    let backoff = kind.zip(note).and_then(|(failure_kind, note)| {
        Some(CertificateBackoff {
            failure_kind,
            next_attempt_at: DateTime::<Utc>::from(note.next?)
                .to_rfc3339_opts(SecondsFormat::Secs, true),
            failures: note.failures,
        })
    });
    CertificateObservation {
        hostname: name.clone(),
        status: CertificateAvailability::Failure,
        last_error: Some(reason),
        backoff,
        via_proxy: false,
    }
}
