//! Evidence Cloud gathers outside the Store and passes in-process with a write. It is
//! never caller testimony: `read` and `write` over HTTPS carry none, only what Cloud found.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use ployz_core::{
    DockerVolumeId, DockerVolumeName, MachineId, MachineName, QualifiedService, Region, RpcError,
    SealingPublicKey,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::command::{Answer, Touched};
use crate::domain::DomainEvidence;
use crate::followup::FollowUp;
use crate::git::AuthorizedRepository;
use crate::id::{ApprovalDigest, EnvironmentId, GithubUserId, Hostname};
use crate::permission::Permission;
use crate::storage::Tx;

/// What Cloud checked for one write. Empty unless Cloud supplies it.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ConfigTrusted")]
pub struct Trusted {
    /// Repositories the calling Organization may read, with the branches Cloud saw.
    #[serde(default)]
    pub repositories: Vec<AuthorizedRepository>,
    /// What Cloud observed of the Organization's public domains and traffic.
    #[serde(default)]
    pub domains: DomainEvidence,
    /// Which Servers hold the Docker Volumes a Deploy would delete, when it deletes any.
    #[serde(default)]
    #[ts(optional)]
    pub volumes: Option<VolumeObservation>,
    /// The regions the Organization's Servers are in, as the caller saw their region
    /// labels: an Environment's default region is refused unless it is one of them.
    /// None when no one looked, which refuses none.
    #[serde(default)]
    #[ts(optional)]
    pub regions: Option<BTreeSet<Region>>,
    /// How many Servers the Organization has, as Cloud counts them: a Deployment is
    /// admitted only when one could run it. None when the caller can't count them,
    /// such as the hidden local Store, which runs its Deployments itself.
    #[serde(default)]
    #[ts(optional)]
    pub servers: Option<u32>,
    /// The Servers that didn't answer Cloud just before a removal's admission: a
    /// removal that failed goes again once one of them answers. None when Cloud
    /// couldn't look, which says nothing of who answered.
    #[serde(default)]
    #[ts(optional)]
    pub unanswered: Option<Vec<MachineId>>,
    /// The Services the Servers run, as Cloud observed them just before a full
    /// Deploy's admission: what its prune removes, by name. None when Cloud didn't
    /// look, so nothing names what a prune removes.
    #[serde(default)]
    #[ts(optional)]
    pub running: Option<RunningObservation>,
    /// The GitHub accounts of the Organization's members, as Cloud linked them: a pull
    /// request deploys without approval only when one of them wrote it. None when Cloud
    /// didn't look, which trusts no one.
    #[serde(default)]
    #[ts(optional)]
    pub members: Option<Vec<GithubUserId>>,
    /// The permissions the caller holds, as Cloud grants them by role: a command
    /// refuses unless the one it names is among them. None when no one checked, which
    /// is only the hidden local Store, whose caller owns everything in it, and Cloud's
    /// own automation. A named caller with none sent holds none ([`Self::held_by`]).
    #[serde(default)]
    #[ts(optional)]
    pub permissions: Option<BTreeSet<Permission>>,
    /// Every Protected Environment of the Organization, by ID, as Cloud read its
    /// Organization's rules: Cloud's evidence, never the caller's testimony. A key's
    /// presence is what makes an Environment Protected; its value is what that
    /// protection asks of this caller. Cloud sends it with every call, system events
    /// included; the Store keeps no protection of its own.
    #[serde(default)]
    #[ts(as = "Option<BTreeMap<EnvironmentId, Protection>>", optional)]
    pub protection: BTreeMap<EnvironmentId, Protection>,
    /// The one Environment the caller's token may write, by ID: a write to any other,
    /// in this Project or another, is refused. None when its grant names none, so it may
    /// write any it has permission to.
    #[serde(default)]
    #[ts(optional)]
    pub environment: Option<EnvironmentId>,
    /// The user Cloud authenticated, by their immutable id, a token by its owner's: what
    /// makes a Deployment someone's own. A name may repeat; this never does. None for
    /// Cloud's own automation and the hidden local Store.
    #[serde(default)]
    #[ts(optional)]
    pub user: Option<String>,
    /// Whether a human must approve a publication that destroys something, and what they
    /// approved.
    #[serde(default)]
    #[ts(as = "Option<Approval>", optional)]
    pub approval: Approval,
    /// Which Deploys `approval` gates. Publish asks only when it destroys something.
    #[serde(default)]
    #[ts(as = "Option<Asks>", optional)]
    pub asks: Asks,
    /// Whether the write came over HTTPS from the CLI, which seals its own secrets:
    /// a plain-text secret from one that doesn't is refused with the update to run.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub from_cli: bool,
    /// The Servers a preview may open on, as Cloud read them: each takes Services and
    /// serves previews. A preview whose Server isn't listed closes, and its pull request
    /// opens one on a listed Server. None when Cloud didn't look, which opens no preview
    /// and closes none for its Server.
    #[serde(default)]
    #[ts(optional)]
    pub preview_homes: Option<Vec<MachineId>>,
    /// The Cluster's Sealing public key, as Cloud read it: what the Store seals a
    /// generated secret to. None when the Cluster has no Server yet, which refuses a
    /// generated secret.
    #[serde(default)]
    #[ts(optional)]
    pub sealing: Option<SealingRecipient>,
    /// The keys a Server of the Cluster trusts, as Cloud read them from it: a preview
    /// rule's signature checks against them before the Store keeps it. None when Cloud
    /// didn't read them, which keeps no preview rule.
    #[serde(default)]
    #[ts(optional)]
    pub signers: Option<Signers>,
}

/// The keys one Server trusts, as its own record lists them.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Signers {
    #[serde(default)]
    pub devices: Vec<ployz_core::DeviceKey>,
    #[serde(default)]
    pub passkeys: Vec<ployz_core::authority::TrustedPasskey>,
    #[serde(default)]
    #[ts(as = "Option<Vec<ployz_core::authority::TrustedGrant>>", optional)]
    pub grants: Vec<ployz_core::authority::TrustedGrant>,
}

impl Signers {
    #[must_use]
    pub fn keys(&self) -> ployz_core::authority::TrustedKeys {
        ployz_core::authority::TrustedKeys::new(
            self.devices.iter().copied(),
            self.passkeys.iter().cloned(),
            self.grants.iter().cloned(),
        )
    }
}

/// The public key a value sealed in the Store is sealed to, which only the Cluster's
/// Machines open.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SealingRecipient {
    pub public_key: SealingPublicKey,
}

/// Whether Cloud asks a human before a publication destroys something, and which
/// destructive set a human approved. Cloud's evidence, never caller testimony.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    /// Nothing asks: the hidden local Store, or an Organization that doesn't require it.
    #[default]
    NotRequired,
    /// A publication that destroys something refuses until a human approves it.
    Required,
    /// Cloud holds a human's approval of exactly this `version:digest`.
    Approved(ApprovalDigest),
}

impl Approval {
    /// Whether the caller carried a person's yes. Every check that would let a write
    /// through unasked weighs a carried yes against the plan as it stands instead, so a
    /// yes to a plan that has since changed asks again, even when the plan now
    /// destroys nothing.
    pub(crate) const fn carried(&self) -> bool {
        matches!(self, Self::Approved(_))
    }
}

/// Which Deploys wait on a human when `approval` is required. Cloud's evidence of who
/// called, never caller testimony.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Asks {
    /// A Deploy asks only when it destroys something new.
    #[default]
    Destroys,
    /// Every Deploy asks, even one that destroys nothing or ships already-Saved State:
    /// an agent asked for it.
    EveryDeploy,
}

/// What a Protected Environment asks of one caller, as Cloud reads its Organization's
/// rules. Cloud's evidence, never caller testimony.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Protection {
    /// The caller may protect it: nothing asks.
    Unasked,
    /// A protector, an owner or admin, must approve every write that ships. An agent's
    /// every-Deploy ask is this too, even from a protector's token, so only an admin
    /// answers it.
    Asks,
    /// An owner's or admin's token whose grant leaves `environments:protect` out:
    /// nothing asks, but its grant decides what it may destroy, and a retry asks unless
    /// it destroys nothing.
    Exempt,
}

impl Trusted {
    /// The Cluster Domain Cloud knows now: what generated domains expand under.
    pub(crate) fn cluster_domain(&self) -> Option<&Hostname> {
        self.domains
            .cluster_domain
            .as_ref()
            .map(|cluster| &cluster.name)
    }

    /// Refuse to admit a Deployment no Server could run: `conflict`, as the
    /// Organization's state refuses it, naming `ployz server add`.
    pub(crate) fn runnable(&self) -> Result<(), RpcError> {
        if self.no_servers() {
            return Err(crate::error::conflict(
                NO_SERVERS,
                FollowUp::ServerAdd { region: None }.details(),
            ));
        }
        Ok(())
    }

    /// This evidence with the Servers a failed Volume check couldn't check named from
    /// `who`'s Deployments: the Server that answered with an error, else those the check
    /// meant to ask. A Server no Deployment ran on keeps its ID.
    pub(crate) fn naming(
        &self,
        tx: &mut dyn Tx,
        who: &crate::Actor,
    ) -> Result<Cow<'_, Self>, RpcError> {
        let Some((observed, failure)) = self
            .volumes
            .as_ref()
            .and_then(|observed| Some((observed, observed.failure.as_ref()?)))
        else {
            return Ok(Cow::Borrowed(self));
        };
        let deployed = crate::deployment::server_names(tx, &who.organization, None)?;
        let named = |server: &MachineId| {
            deployed
                .get(server)
                .cloned()
                .unwrap_or_else(|| server.to_string())
        };
        let servers = match &failure.stage {
            ObservationStage::Answered { server } => server.iter().map(named).collect(),
            ObservationStage::Unreachable => observed.unanswered.iter().map(named).collect(),
        };
        let mut trusted = self.clone();
        if let Some(failure) = trusted
            .volumes
            .as_mut()
            .and_then(|observed| observed.failure.as_mut())
        {
            failure.servers = servers;
        }
        Ok(Cow::Owned(trusted))
    }

    /// What seals and refuses secrets for `who` under this evidence.
    pub(crate) fn sealer<'a>(&'a self, who: &'a crate::Actor) -> crate::client_sealed::Sealer<'a> {
        crate::client_sealed::Sealer {
            organization: &who.organization,
            recipient: self.sealing.as_ref(),
            from_cli: self.from_cli,
        }
    }

    /// Cloud counted no Server: nothing runs, and nothing is left on one.
    pub(crate) const fn no_servers(&self) -> bool {
        matches!(self.servers, Some(0))
    }

    /// This evidence as `who` is checked against it. A named caller with no permission
    /// set holds none: Cloud sends every user's set, so a missing one is a defect, not
    /// a grant. Only the Store's own automation and the local Store go unchecked.
    pub(crate) fn held_by(&self, who: &crate::Actor) -> Cow<'_, Self> {
        if who.principal.is_some() && self.permissions.is_none() {
            Cow::Owned(Self {
                permissions: Some(BTreeSet::new()),
                ..self.clone()
            })
        } else {
            Cow::Borrowed(self)
        }
    }

    /// Whether the caller holds `permission`, as [`Self::admit`] checks it.
    pub(crate) fn holds(&self, permission: Permission) -> bool {
        self.permissions
            .as_ref()
            .is_none_or(|held| held.contains(&permission))
    }

    /// Whether Environment `id` is Protected, as Cloud says.
    pub(crate) fn protects(&self, id: &EnvironmentId) -> bool {
        self.protection.contains_key(id)
    }

    /// The one Protected Environment fence: a caller without
    /// [`EnvironmentsProtect`](Permission::EnvironmentsProtect) is refused when
    /// `touches` says this write reaches into a Protected Environment, and the
    /// refusal's details name what it reaches.
    pub(crate) fn admit_protect(
        &self,
        touches: impl FnOnce() -> Result<Option<serde_json::Value>, RpcError>,
    ) -> Result<(), RpcError> {
        let Err(mut refused) = self.admit(Permission::EnvironmentsProtect) else {
            return Ok(());
        };
        let Some(reached) = touches()? else {
            return Ok(());
        };
        if let (serde_json::Value::Object(details), serde_json::Value::Object(reached)) =
            (&mut refused.details, reached)
        {
            details.extend(reached);
        }
        Err(refused)
    }

    pub(crate) fn admit(&self, permission: Permission) -> Result<(), RpcError> {
        match &self.permissions {
            Some(held) if !held.contains(&permission) => Err(crate::error::forbidden(
                format!("Needs {permission}"),
                serde_json::json!({ "permission": permission }),
            )),
            _ => Ok(()),
        }
    }

    /// Refuse `answer` unless every Environment it touched is this token's. One that
    /// names none is refused too: what touched no Environment belongs to none of them.
    pub(crate) fn refuse_written_outside_environments(
        &self,
        answer: &impl Answer,
    ) -> Result<(), RpcError> {
        let Some(allowed) = &self.environment else {
            return Ok(());
        };
        let touched = answer.touched();
        if touched.is_empty() {
            return Err(outside(allowed));
        }
        for touched in touched {
            let Touched::Config(id) = touched;
            if id != allowed {
                return Err(outside(allowed));
            }
        }
        Ok(())
    }

    /// Refuse a write to Environment `id` outside this token's Environment before it
    /// asks a human to approve anything there.
    pub(crate) fn writes(&self, id: &EnvironmentId) -> Result<(), RpcError> {
        match &self.environment {
            Some(allowed) if allowed != id => Err(outside(allowed)),
            _ => Ok(()),
        }
    }
}

fn outside(allowed: &EnvironmentId) -> RpcError {
    crate::error::forbidden(
        "This token can deploy only to the Environment it was made for.",
        serde_json::json!({ "environment": allowed }),
    )
}

/// Why nothing deploys in an Organization without Servers, worded as Cloud's
/// refusal of a runtime read without them.
pub(crate) const NO_SERVERS: &str =
    "This Organization has no servers yet, so nothing deployed. Add one, then deploy again.";

/// What the Servers answered when asked which of `sought` they hold. It is relative
/// to the observer: a Server that did not answer is named, never assumed empty.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct VolumeObservation {
    /// The Docker Volumes asked about.
    pub sought: Vec<DockerVolumeName>,
    /// Each one found, on the Server holding it.
    pub held: Vec<DockerVolumeId>,
    /// Servers that did not answer, or were not asked: what they hold is unknown.
    pub unanswered: Vec<MachineId>,
    /// Why the observer couldn't check the Servers at all: then nothing was checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub failure: Option<ObservationFailure>,
}

impl VolumeObservation {
    /// The observation of a check of `sought` that failed: `unanswered` names each
    /// Server it meant to ask, when the observer knows them.
    #[must_use]
    pub fn failed(
        sought: Vec<DockerVolumeName>,
        unanswered: Vec<MachineId>,
        failure: ObservationFailure,
    ) -> Self {
        Self {
            sought,
            held: Vec::new(),
            unanswered,
            failure: Some(failure),
        }
    }
}

/// The Services running on the Servers that answered, by Namespace.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RunningObservation {
    /// Each Service with a Container on a Server that answered.
    pub services: Vec<QualifiedService>,
    /// Servers that should answer and did not: what they run is unknown. One already
    /// marked down isn't asked, as a Deploy's prune leaves it alone.
    pub unanswered: Vec<MachineId>,
    /// Why the observer couldn't check the Servers at all: then nothing was checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub failure: Option<ObservationFailure>,
    /// Each of `unanswered`, by name, that didn't answer because the observer's entry
    /// finds large packets to it dropped on its mesh path. It only explains: a Server
    /// it leaves out is no less unanswered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<MachineName>>", optional)]
    pub dropped: Vec<MachineName>,
}

/// Why an observer couldn't check the Servers, and where the check stopped.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ObservationFailure {
    pub stage: ObservationStage,
    /// The observer's sentence for what failed.
    pub reason: String,
    /// Each source below `reason`, outermost first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub cause: Vec<String>,
    /// The endpoint the check dialed, as the user gave it, when the observer doesn't
    /// know which Server it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub endpoint: Option<String>,
    /// The Servers it couldn't check, by name: the Store fills them from its
    /// Deployments before it reviews ([`Trusted::naming`]).
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) servers: Vec<String>,
}

/// Where a Volume check stopped.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ObservationStage {
    /// No Server could be reached.
    Unreachable,
    /// A Server answered the check with an error: `server`, when the observer knows
    /// which.
    Answered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        server: Option<MachineId>,
    },
}

impl ObservationFailure {
    /// `error`, from reaching the Servers.
    #[must_use]
    pub fn unreachable(error: RpcError) -> Self {
        Self::at(ObservationStage::Unreachable, error)
    }

    /// `error`, the answer of `server` (when known) to the check.
    #[must_use]
    pub fn answered(server: Option<MachineId>, error: RpcError) -> Self {
        Self::at(ObservationStage::Answered { server }, error)
    }

    /// This failure, from dialing `endpoint`.
    #[must_use]
    pub fn at_endpoint(self, endpoint: Option<String>) -> Self {
        Self { endpoint, ..self }
    }

    fn at(stage: ObservationStage, error: RpcError) -> Self {
        Self {
            stage,
            reason: error.message,
            cause: error.cause,
            endpoint: None,
            servers: Vec::new(),
        }
    }
}
