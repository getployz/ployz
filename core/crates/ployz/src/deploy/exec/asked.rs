//! Snapshot before start: before a Service's first new Container or hook of a Deploy
//! starts, each Server running a Service it names snapshots that Service's Volumes. A
//! snapshot that can't be taken warns, and the Deploy goes on.

use std::collections::BTreeSet;

use ployz_core::{
    DeployWarning, ServiceName,
    baton::{SnapshotAsk, SnapshotVolumeRequest},
};

use super::Shared;
use crate::deploy::machine_calls::MachineOperations;
use crate::deploy::progress::Progress;

/// The Services whose asked-for snapshots this Deploy has taken, or is taking.
#[derive(Default)]
pub(super) struct AskedOnce(tokio::sync::Mutex<BTreeSet<ServiceName>>);

pub(super) async fn before_start<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    shared: &Shared<'_>,
    service: &ServiceName,
) {
    let Some(asked) = shared.plan.facts.asked.get(service) else {
        return;
    };
    let mut taken = shared.asked.0.lock().await;
    if !taken.insert(service.clone()) {
        return;
    }
    for of in &asked.unknown {
        progress.warn(DeployWarning::SnapshotMissed {
            service: service.clone(),
            of: of.clone(),
            reason: "this Environment has no such Service".to_owned(),
        });
    }
    for (of, machine_id, volume) in &asked.volumes {
        let request = SnapshotVolumeRequest {
            name: volume.clone(),
            ask: SnapshotAsk::Asked {
                deployment: shared.plan.run().clone(),
                service: service.clone(),
            },
        };
        if let Err(error) = client.snapshot_volume(machine_id, request).await {
            progress.warn(DeployWarning::SnapshotMissed {
                service: service.clone(),
                of: of.clone(),
                reason: format!(
                    "{volume} on {}: {}",
                    shared.report.machine_name(machine_id),
                    error.message.trim_end_matches('.')
                ),
            });
        }
    }
}
