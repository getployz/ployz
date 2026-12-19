use std::collections::BTreeSet;

use ployz_core::{
    DeployWarning, ServiceName,
    mirror::{SnapshotAsk, SnapshotVolumeRequest},
};

use super::Shared;
use crate::deploy::machine_calls::MachineOperations;
use crate::deploy::planning::AskedVolume;
use crate::deploy::progress::Progress;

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
    for AskedVolume {
        service: of,
        server: machine_id,
        volume,
    } in &asked.volumes
    {
        let request = SnapshotVolumeRequest {
            deploy_lease: None,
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
