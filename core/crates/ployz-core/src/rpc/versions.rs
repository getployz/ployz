//! What one Server keeps of each Service it ran: the signed versions that admitted its
//! creations, what pushes ran, and how its recent creations ended. Each holds at most
//! [`KEPT_PER_SERVICE`] rows per [`ServiceId`], newest first, and outlives the Service's
//! last copy on the Server.
//!
//! A kept version is a replay of statements a person signed. Every Server that takes one
//! checks each signature against the keys it trusts, so whoever reads these can withhold
//! a version but can't forge one.

use crate::{
    ContainerId, ContainerRefusalReason, DeploymentLogId, Namespace, ResolvedServiceSpec,
    ServiceId, ServiceName,
    authority::{
        CommitSha, PayloadDigest, RuleId, ServiceVersion, Signed, SourceBuilt, Timestamp, VersionId,
    },
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How many signed versions, pushes and deploy outcomes each a Server keeps per Service.
pub const KEPT_PER_SERVICE: u32 = 10;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ListServiceVersionsRequest {
    pub service_id: ServiceId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceVersions {
    /// Newest first: the version this Server last created a copy under leads.
    pub versions: Vec<KeptServiceVersion>,
}

/// One spec this Server created a copy of under signed versions, with those versions, or for
/// a push to a branch, with none.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct KeptServiceVersion {
    /// The digest the versions sign.
    pub digest: PayloadDigest,
    pub namespace: Namespace,
    pub spec: ResolvedServiceSpec,
    /// The versions of `digest` the creation carried, with the parentless ones they edit,
    /// which a creation of `spec` on another Server carries again.
    pub signed: Vec<Signed<ServiceVersion>>,
    /// The Server's answer for the source `spec`'s image was built from, when the versions
    /// sign that source rather than the image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_built: Option<SourceBuilt>,
    /// The tag `spec`'s image was pinned from: `nginx:1.29-alpine` of
    /// `nginx:1.29-alpine@sha256:…`. `None` for an image named by digest alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_tag: Option<String>,
    /// The commit a push built `spec`'s image from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commit: Option<CommitSha>,
    /// When this Server last created a copy under it, on its own clock.
    pub kept_at: Timestamp,
}

/// Ask what a Server remembers of `versions` of one Service. A Server asks every other one
/// before it makes a copy under them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RecallVersionsRequest {
    pub namespace: Namespace,
    pub service: ServiceName,
    pub service_id: ServiceId,
    pub versions: Vec<VersionId>,
    /// Also answer the newest commit of this automatic deploy rule's branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rule: Option<RuleId>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct VersionsRecalled {
    /// One per version asked, in order.
    pub versions: Vec<VersionMemory>,
    /// Set when the request named a rule, unless this Server is too old to know its branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub branch: Option<BranchRecalled>,
    /// One per copy of the Service that is In or Held here. A Server too old to say leaves
    /// it out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<ServingCopy>>")]
    pub serving: Vec<ServingCopy>,
}

/// What one serving copy runs, whoever approved it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ServingCopy {
    /// `None` when its spec doesn't say exactly what it runs, or its Server never recorded
    /// when it was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub digest: Option<PayloadDigest>,
    /// When the first of the copies that repeat each other was made.
    pub since: Timestamp,
    /// The signed versions and the rule's build it runs under.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<VersionId>>")]
    pub versions: Vec<VersionId>,
}

/// What one Server remembers of the branch a rule deploys.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct BranchRecalled {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub head: Option<BranchHead>,
}

/// The newest commit a Server knows a branch to have pointed at. Every time is GitHub's own,
/// from the answer that named the commit, so Servers whose clocks differ compare them.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, TS)]
pub struct BranchHead {
    pub commit: CommitSha,
    /// When it was first read, since the branch last pointed at another commit.
    pub since: Timestamp,
    /// When it was last read.
    pub at: Timestamp,
    /// When another commit was last read, if one was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub after: Option<Timestamp>,
}

/// What one Server remembers of one signed version, on its own clock.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct VersionMemory {
    /// When a copy of it was last made or went In here, or it first changed one in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_run: Option<Timestamp>,
    /// Whether a copy it made or changed, and that may serve, is here, running or not. One that
    /// is Out only waits to be removed.
    pub held: bool,
    /// When the newest copy of the Service made under anything else, and that went In here,
    /// was created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub overtaken: Option<Timestamp>,
}

/// Tell a Server, before a Deploy applies them, of the versions of one Service that change
/// its copies here without making one, such as a new limit or fewer replicas. No creation
/// carries those, so nothing else tells the Server they were used.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ApplyVersionsRequest {
    #[serde(deserialize_with = "crate::authority::version::at_most_presented")]
    pub versions: Vec<Signed<ServiceVersion>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct VersionsApplied {}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ListDeployHistoryRequest {
    pub service_id: ServiceId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DeployHistory {
    /// Newest first.
    pub deploys: Vec<DeployRecord>,
}

/// One creation of a Service's copy this Server admitted, and how it ended.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DeployRecord {
    /// On this Server's clock.
    pub at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployment_id: Option<DeploymentLogId>,
    /// `None` when the spec couldn't be hashed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub digest: Option<PayloadDigest>,
    pub outcome: CreationOutcome,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CreationOutcome {
    /// The copy runs, healthy or with no health to wait for.
    Started {
        container_id: ContainerId,
    },
    /// The copy started and failed its healthcheck.
    Unhealthy {
        container_id: ContainerId,
    },
    Refused {
        reason: ContainerRefusalReason,
    },
    /// The create failed.
    Failed {
        message: String,
    },
}
