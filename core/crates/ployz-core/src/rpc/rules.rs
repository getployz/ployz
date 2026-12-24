//! The automatic deploy rules a Cluster's Servers hold. A person's client hands a Server
//! the rule they signed to hold, and a driver lists what the Servers hold to find what a
//! push or a registry tag deploys. Holding adds no trust: a Server holds only a rule a key
//! it trusts signed.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    Namespace, RuleInstall, ServiceId, ServiceName,
    authority::{Approver, PayloadDigest, RuleId, Timestamp, VersionId},
};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ListRulesRequest {}

/// Every rule this Server holds that a key it trusts now signed, with each Service's spec.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeldRules {
    pub rules: Vec<RuleInstall>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HoldRuleRequest {
    pub install: RuleInstall,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RuleHeld {
    pub generation: u64,
}

/// Ask whether an automatic deploy rule started a copy of one version that runs in rotation
/// on this Server. A Server asks every other one before it makes another copy of that
/// version with nothing signed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct FindRuleCopyRequest {
    pub namespace: Namespace,
    pub service: ServiceName,
    pub service_id: ServiceId,
    /// Its image and every setting it signs.
    pub digest: PayloadDigest,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RuleCopyFound {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub admitted: Option<RuleAdmission>,
}

/// What admitted a copy an automatic deploy rule started. The Server asking checks each
/// signer against the keys it trusts, and each time against the Service's floor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RuleAdmission {
    pub rule: RuleId,
    pub generation: u64,
    pub by: SignedBy,
    /// The person's pick of an older commit, when the copy runs one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub picked: Option<SignedBy>,
    /// The build of the branch's newest commit it runs. A Server too old to know it leaves it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub build: Option<VersionId>,
    /// When the first of the copies that repeat each other was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub made_at: Option<Timestamp>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SignedBy {
    pub signer: Approver,
    pub at: Timestamp,
}
