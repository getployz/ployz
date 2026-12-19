//! Typed requests and answers for one Machine's Deploy lease on one Environment.
//!
//! A Machine keeps its leases in memory: a restart drops them all, and a lease it ended
//! never matches a later grant, since each grant mints a fresh [`DeployLeaseId`].
//!
//! Every request that changes an Environment's Containers or Volumes takes a
//! [`DeployLease`](crate::DeployLease) as `deploy_lease`: `EnsureContainer`,
//! `EnsurePinnedContainer`, `PrepareVolumes`, `RemoveVolume`, `RemoveVolumeExact`,
//! `SetVolumeSize`, `SeedVolume`, `SeedCopy`, `SnapshotVolume`, `MirrorVolume`,
//! `UpdateContainerLimits`, `UpdateContainerPlacement`, `RestoreHandoff`, `ClosePreview`,
//! `RestoreTrash`, `RestoreTrashInto` and `RemoveKeptVolumes`, and so does the copy listing
//! `ListVolumes`. The Machine refuses such a step ([`DEPLOY_LEASE_LOST`]) unless the lease
//! is its current live grant for that Environment and the step touches nothing outside it.
//! A step with no lease passes from a Full caller; an Operator's is refused
//! ([`DEPLOY_LEASE_HELD`]) while another run holds a live lease on an Environment it
//! touches, or a step of an ended lease still runs there.

use crate::{DeployLeaseId, DeploymentLogId, Namespace};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// `details.reason` of the `conflict` a Machine answers a step whose lease is not its
/// current live grant for the step's Environment.
pub const DEPLOY_LEASE_LOST: &str = "deploy_lease_lost";

/// `details.reason` of the `conflict` a Machine answers an Operator's step that carries no
/// lease, in an Environment another run holds a live lease on there.
pub const DEPLOY_LEASE_HELD: &str = "deploy_lease_held";

/// The longest TTL a Machine grants; a longer ask gets this.
pub const MAX_DEPLOY_LEASE_TTL_SECONDS: u64 = 600;

/// Take this Machine's Deploy lease for `environment`. A resend carrying the same
/// `resend_key` answers the live grant it got.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct AcquireDeployLeaseRequest {
    pub environment: Namespace,
    /// The run's name, shown to another run the lease makes wait. It proves nothing.
    pub holder_run: DeploymentLogId,
    pub resend_key: crate::DeployLeaseResendKey,
    /// How long the lease lives without a renewal, on this Machine's clock. At most
    /// [`MAX_DEPLOY_LEASE_TTL_SECONDS`], and at least one second.
    pub ttl_seconds: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "lease", rename_all = "snake_case")]
pub enum DeployLeaseAcquired {
    Granted {
        lease_id: DeployLeaseId,
        /// How many grants this Machine made for the Environment since it started,
        /// this one included. A restart starts it again; only `lease_id` fences.
        epoch: u64,
        expires_in_seconds: u64,
    },
    /// Another run holds the live lease, or a step outside any lease still runs.
    Held {
        /// The holding run's name, or `None` for a step with no lease.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        holder_run: Option<DeploymentLogId>,
        expires_in_seconds: u64,
    },
}

/// Keep a live lease for its TTL again from now.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RenewDeployLeaseRequest {
    pub lease_id: DeployLeaseId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "lease", rename_all = "snake_case")]
pub enum DeployLeaseRenewed {
    Renewed {
        expires_in_seconds: u64,
    },
    /// The lease lapsed, or is no longer this Machine's grant.
    Lost,
}

/// End a lease and learn whether it stayed live from its grant to now.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ReleaseDeployLeaseRequest {
    pub lease_id: DeployLeaseId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "lease", rename_all = "snake_case")]
pub enum DeployLeaseReleased {
    /// The lease was still this Machine's grant. `held_throughout` is false when its TTL
    /// lapsed on the way, so a step it carried after that was refused, and the driver
    /// reports this Machine partial.
    Released { held_throughout: bool },
    /// The lease is no longer this Machine's grant: another run took the Environment, an
    /// operator broke it, or the Machine restarted. The driver reports this Machine partial.
    Lost,
}

/// An operator's end of whatever lease this Machine holds for `environment`, from a Device
/// with Full access or this Server's own socket.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct BreakDeployLeaseRequest {
    pub environment: Namespace,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DeployLeaseBroken {
    /// The run whose lease ended, or `None` when the Environment held none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub holder_run: Option<DeploymentLogId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_read_by_their_lease_tag() {
        let lease_id = DeployLeaseId::parse("0".repeat(32)).unwrap();
        let wire = serde_json::to_value(DeployLeaseAcquired::Granted {
            lease_id,
            epoch: 3,
            expires_in_seconds: 60,
        })
        .unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "lease": "granted", "lease_id": "0".repeat(32), "epoch": 3, "expires_in_seconds": 60,
            })
        );
        let released: DeployLeaseReleased = serde_json::from_value(
            serde_json::json!({"lease": "released", "held_throughout": false}),
        )
        .unwrap();
        assert_eq!(
            released,
            DeployLeaseReleased::Released {
                held_throughout: false
            }
        );
        let lost: DeployLeaseRenewed =
            serde_json::from_value(serde_json::json!({"lease": "lost"})).unwrap();
        assert_eq!(lost, DeployLeaseRenewed::Lost);
        let resend_key = crate::DeployLeaseResendKey::random();
        let shown = format!("{lease_id:?} {resend_key:?} {lease_id} {resend_key}");
        assert!(
            !shown.contains(lease_id.as_str()) && !shown.contains(resend_key.as_str()),
            "a lease ID and a resend key never print: {shown}"
        );
        let carried = crate::DeployLease {
            environment: Namespace::parse("web").unwrap(),
            lease_id,
        };
        assert_eq!(
            serde_json::to_value(&carried).unwrap(),
            serde_json::json!({"environment": "web", "lease_id": "0".repeat(32)})
        );
    }
}
