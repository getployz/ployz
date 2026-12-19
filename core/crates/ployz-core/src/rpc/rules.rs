//! The automatic deploy rules a Cluster's Servers hold. A person's client hands a Server
//! the rule they signed to hold, and a driver lists what the Servers hold to find what a
//! push or a registry tag deploys. Holding adds no trust: a Server holds only a rule a key
//! it trusts signed, and checks the rule again before it acts on it.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::RuleInstall;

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
