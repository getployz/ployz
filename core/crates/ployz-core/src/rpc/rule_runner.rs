//! What a GitHub Actions runner asks a Server on [`RULE_RUNNER_ALPN`], and what the
//! Server answers: one JSON request per QUIC stream, and one JSON reply on it.
//!
//! The connection carries no key. Each request carries a GitHub Actions OIDC token,
//! which the Server checks against a rule a person signed before it acts.
//!
//! After its build, a runner proves each step with the built claim's token
//! ([`RuleBuilt`]): it takes the Server's Deploy lease for the rule's Environment, lists
//! the rule's copies there, and creates and retires copies carrying that lease, which the
//! Server fences as it fences any leased step.

use std::{collections::BTreeMap, net::SocketAddr};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    BuildGrantId, BuildGrantMinted, BuildGrantRepository, ContainerId, ContainerKind,
    ContainerRuntimeObservation, ContainerWant, CopyRotation, DeployLease, DeployLeaseAcquired,
    DeployLeaseId, DeployLeaseReleased, DeployLeaseRenewed, DeployLeaseResendKey, DeploymentLogId,
    EnsuredContainer, Gen, GithubToken, MachineId, ManagementIdentity, RequestedServiceSpec,
    RpcError, RuleId, SealedRecord, SealingPublicKey, ServiceId, ServiceName,
    authority::{
        AttestKey, AutoDeployRule, BuildClaim, CommitAuthority, CommitSha, RecipientKey, Signed,
    },
};

pub const RULE_RUNNER_ALPN: &[u8] = b"ployz/rule-runner/1";

/// `details.reason` of a check-in refused because the Server holds no rule for the run's
/// repository: the run has nothing to build.
pub const RULE_RUNNER_NO_RULE: &str = "no_rule";

/// `details.reason` of a hook refused because this build's pre-deploy command already ran
/// on that Server: an earlier run of the same build owns the rollout.
pub const RULE_RUNNER_HOOK_RAN: &str = "hook_ran";

/// The most bytes one request may take. A rule's specs ride in a check-in.
pub const RULE_RUNNER_REQUEST_BYTES: usize = 1 << 20;

/// The audience a check-in token names: `ployz-rule:` and the Cluster's Sealing public
/// key in hex.
#[must_use]
pub fn check_in_audience(cluster: &SealingPublicKey) -> String {
    use std::fmt::Write as _;
    cluster
        .as_bytes()
        .iter()
        .fold(String::from("ployz-rule:"), |mut audience, byte| {
            write!(audience, "{byte:02x}").expect("writing to a String cannot fail");
            audience
        })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuleRunnerRequest {
    CheckIn(RuleCheckIn),
    Grant(Box<RuleRunnerGrant>),
    /// Take, renew or end this Server's Deploy lease for the rule's Environment.
    Lease(Box<RuleRunnerLease>),
    /// List the rule's copies on this Server, under its lease.
    Copies(Box<RuleRunnerCopies>),
    /// Create a Service Container under a held rule.
    Deploy(Box<RuleRunnerDeploy>),
    /// Create a pre-deploy hook under a held rule, which runs once per build.
    RunHook(Box<RuleRunnerDeploy>),
    /// Remove a copy of the rule's Service that a running copy on this Server replaced.
    Retire(Box<RuleRunnerRetire>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleCheckIn {
    /// A token whose audience is [`check_in_audience`]. Spent on this Server.
    pub token: GithubToken,
    /// A token that may read the repository's branch head, such as the run's
    /// `${{ github.token }}`. `None` reads a public repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<GithubToken>,
    /// A rule for Servers to hold, when they don't hold it yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<Box<RuleInstall>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RuleInstall {
    pub rule: Signed<AutoDeployRule>,
    pub templates: BTreeMap<ServiceName, RequestedServiceSpec>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleCheckedIn {
    pub machine: MachineId,
    pub cluster: SealingPublicKey,
    /// The key a build's Sealed values are attested from, which only a Cluster Server holds.
    pub attest: AttestKey,
    /// Every rule held here that the token's run builds.
    pub rules: Vec<CheckedInRule>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckedInRule {
    pub rule: Signed<AutoDeployRule>,
    pub templates: BTreeMap<ServiceName, RequestedServiceSpec>,
    pub machines: Vec<RuleMachine>,
}

/// A Server the rule deploys to, and where to dial it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleMachine {
    pub id: MachineId,
    /// `None` for a Server whose record predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub management_identity: Option<ManagementIdentity>,
    pub addresses: Vec<SocketAddr>,
}

/// A grant for one push of a held rule's build. Everything but `rule` and `token` is the
/// runner's own word, which the Server checks by recomputing the token's audience.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleRunnerGrant {
    pub rule: RuleId,
    /// A token whose audience is the grant's [`BuildClaim`]. Spent on this Server.
    pub token: GithubToken,
    pub service: ServiceName,
    pub commit: CommitSha,
    pub authority: CommitAuthority,
    pub recipient: RecipientKey,
    pub holder: BuildGrantId,
    pub repository: BuildGrantRepository,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<SealedRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<GithubToken>,
}

/// A built image of a held rule: the proof every step after the build carries. The token
/// is not spent, so one token of the built claim admits the build on every Server of the
/// rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleBuilt {
    pub rule: RuleId,
    /// A token whose audience is `claim`'s.
    pub token: GithubToken,
    pub claim: BuildClaim,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<GithubToken>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleRunnerLease {
    pub built: RuleBuilt,
    pub step: RuleLeaseStep,
}

/// A step on this Server's Deploy lease for the rule's Environment, which the Server names
/// from the rule, never from the runner.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "lease", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuleLeaseStep {
    Acquire {
        holder_run: DeploymentLogId,
        resend_key: DeployLeaseResendKey,
        ttl_seconds: u64,
    },
    Renew {
        lease_id: DeployLeaseId,
    },
    Release {
        lease_id: DeployLeaseId,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleRunnerCopies {
    pub built: RuleBuilt,
    pub deploy_lease: DeployLease,
}

/// One copy of a rule's Service on a Server: what a runner needs to replace it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleCopy {
    pub id: ContainerId,
    pub service: ServiceName,
    pub service_id: ServiceId,
    pub kind: ContainerKind,
    /// The image the copy runs, as its spec names it.
    pub image: String,
    #[serde(rename = "gen")]
    pub r#gen: Gen,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<CopyRotation>,
    pub runtime: ContainerRuntimeObservation,
    /// The copy this Server made to take this one's place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<ContainerId>,
}

/// One Container of a held rule's build, under this Server's Deploy lease.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleRunnerDeploy {
    pub built: RuleBuilt,
    pub deploy_lease: DeployLease,
    pub want: ContainerWant,
}

/// Remove `container`, once a running copy this Server made replaced it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleRunnerRetire {
    pub built: RuleBuilt,
    pub deploy_lease: DeployLease,
    pub container: ContainerId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", content = "reply", rename_all = "snake_case")]
pub enum RuleRunnerReply {
    CheckedIn(RuleCheckedIn),
    Granted(BuildGrantMinted),
    LeaseAcquired(DeployLeaseAcquired),
    LeaseRenewed(DeployLeaseRenewed),
    LeaseReleased(DeployLeaseReleased),
    Copies(Vec<RuleCopy>),
    /// What the Server observes once the Container is made. `verified` carries the MAC a
    /// later Server of this Cluster takes in place of a token.
    Ensured(Box<EnsuredContainer>),
    Refused(RpcError),
}
