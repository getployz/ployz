//! The automatic deploy rules a deploy signs with this client's key: what a person reads of
//! them first, and handing them to the Servers.

use std::collections::BTreeSet;

use ployz_core::authority::{
    AddedFromGithub, RepositoryName, RuleDraftError, RuleInstall, RuleSummary, RuleToSign,
    RulesAsked, Signed, Signer, SignerKey, Timestamp,
};
use ployz_core::patch::{Base, Overlay};
use ployz_core::{
    MachineId, Namespace, RequestedServiceSpec, ResolvedServiceSpec, RuleId, SealingPublicKey,
    ServiceName,
};

use crate::connect::Client;
use crate::drive::rules::{HeldRules, MOST_RULES, RuleHandedOut};
use crate::patch::{Fleet, Live, Observed, PatchDeployError, cluster, read_live};

/// A rule this client signed, and which Servers took it.
#[derive(Debug)]
pub struct SignedRule {
    pub install: RuleInstall,
    pub summary: RuleSummary,
    pub handed_out: RuleHandedOut,
}

/// What a Deploy signs for deploy on push beyond what its Patch changes.
#[derive(Clone, Debug, Default)]
pub struct PushTerms {
    /// The Services added from GitHub, which their first build starts.
    pub added: Vec<AddedFromGithub>,
    /// The Services still staged, and those that ran only on a Server that is gone. A covered
    /// Service that is neither and runs nowhere was discarded. `None` when nobody can say.
    pub kept: Option<BTreeSet<ServiceName>>,
    /// What GitHub calls the held rules' repositories now, as far as anyone asked.
    pub repositories: Vec<RepositoryName>,
    /// What a person read of the rules, which are all this signs. `None` for a client that
    /// shows them only once they are signed.
    pub shown: Option<Vec<RuleSummary>>,
}

/// What the Servers ran before a Deploy.
pub(crate) struct Before {
    /// Once per distinct spec, newest first.
    running: Vec<ResolvedServiceSpec>,
    /// Every Service a Server runs or last ran, when that can be told.
    names: Option<BTreeSet<ServiceName>>,
}

impl Before {
    pub(crate) fn of(base: &Base) -> Self {
        Self {
            running: (base.services())
                .flat_map(|(.., specs)| specs)
                .cloned()
                .collect(),
            names: base.names(),
        }
    }
}

/// A Deploy, as the rules it signs are drafted from it.
pub(crate) struct Landing<'a> {
    pub(crate) namespace: &'a Namespace,
    pub(crate) before: Before,
    pub(crate) overlay: &'a Overlay,
    pub(crate) terms: &'a PushTerms,
}

impl Landing<'_> {
    fn draft(
        self,
        cluster: SealingPublicKey,
        machines: Vec<MachineId>,
        held: Vec<RuleInstall>,
        signer: SignerKey,
    ) -> Result<Vec<RuleToSign>, RuleDraftError> {
        let landing: Vec<RequestedServiceSpec> = (self.overlay.targets.iter())
            .map(|target| target.spec.clone())
            .collect();
        let asked = RulesAsked {
            held,
            machines,
            running: self.before.running,
            removed: self.overlay.removals.iter().cloned().collect(),
            added: self.terms.added.clone(),
            turned_on: None,
            silent: Vec::new(),
            present: (self.before.names.zip(self.terms.kept.clone()))
                .map(|(ran, kept)| ran.into_iter().chain(kept).collect()),
            repositories: self.terms.repositories.clone(),
            seed: RuleId::from_bytes(uuid::Uuid::new_v4().into_bytes()),
        };
        asked.draft(
            (cluster, self.namespace),
            &landing,
            (Timestamp::now(), signer),
        )
    }
}

/// Sign the rules `landing` needs and hand each to every Server, or refuse when one reached
/// none: the next push would deploy other settings than the ones just signed.
pub(crate) async fn sign<F: Fleet>(
    fleet: &F,
    cluster: SealingPublicKey,
    landing: Landing<'_>,
    signer: &Signer,
) -> Result<Vec<SignedRule>, PatchDeployError> {
    let held = fleet.rules().await.map_err(PatchDeployError::Read)?.rules;
    let machines = fleet.every().into_iter().collect();
    let shown = landing.terms.shown.as_ref();
    let drafted = landing.draft(cluster, machines, held, SignerKey::from(signer.public()))?;
    if shown.is_some_and(|shown| !drafted.iter().map(|rule| &rule.summary).eq(shown)) {
        return Err(PatchDeployError::RulesChanged);
    }
    let mut summaries = Vec::new();
    let mut installs = Vec::new();
    for RuleToSign {
        rule,
        templates,
        summary,
    } in drafted
    {
        let rule = Signed::sign(&rule, signer).map_err(PatchDeployError::Sign)?;
        installs.push(RuleInstall { rule, templates });
        summaries.push(summary);
    }
    let mut handed_out = Vec::new();
    for installs in installs.chunks(MOST_RULES) {
        handed_out.extend((fleet.hold(installs.to_vec()).await).map_err(PatchDeployError::Read)?);
    }
    if let Some(unheld) = handed_out.iter_mut().find(|rule| rule.held.is_empty()) {
        return Err(PatchDeployError::RuleUnheld {
            missed: std::mem::take(&mut unheld.missed),
        });
    }
    Ok((installs.into_iter().zip(summaries))
        .zip(handed_out)
        .map(|((install, summary), handed_out)| SignedRule {
            install,
            summary,
            handed_out,
        })
        .collect())
}

/// Every rule the Servers hold, for [`review`]. A Server `live` is missing isn't waited on
/// again.
///
/// # Errors
/// Returns when no Server says which rules it holds.
pub async fn held(client: &mut Client, live: &Observed) -> Result<HeldRules, PatchDeployError> {
    (crate::drive::rules::held(client, live.silent()).await).map_err(PatchDeployError::Read)
}

/// What a person reads of the rules a Deploy signs, before it signs any: `overlay` landing on
/// `base`, with `terms`, while the Servers hold `held`.
///
/// # Errors
/// Returns when a Service can't deploy on push.
pub async fn review(
    client: &mut Client,
    namespace: &Namespace,
    (base, overlay): (&Base, &Overlay),
    terms: &PushTerms,
    held: &HeldRules,
) -> Result<Vec<RuleSummary>, PatchDeployError> {
    let machines = (client.machines().await)
        .map_err(|error| PatchDeployError::Read(crate::connect::rpc_error(error)))?
        .into_iter()
        .map(|observed| observed.machine.id)
        .collect();
    let landing = Landing {
        namespace,
        before: Before::of(base),
        overlay,
        terms,
    };
    let cluster = cluster(client).await?;
    let absent_from_summaries = SignerKey::from(Signer::from_seed(&[0; 32]).public());
    Ok((landing
        .draft(cluster, machines, held.rules.clone(), absent_from_summaries)?
        .into_iter())
    .map(|rule| rule.summary)
    .collect())
}

/// Sign the rules the Services added in `terms` ship under and hand them to every Server, for
/// a Deploy that starts nothing else. Their first build, which a drive makes, starts them.
///
/// # Errors
/// As [`crate::patch::deploy`] before its first lease, and
/// [`PatchDeployError::RuleUnheld`] when no Server took one.
pub async fn cover(
    client: &mut Client,
    namespace: &Namespace,
    terms: &PushTerms,
    signer: &Signer,
) -> Result<Vec<SignedRule>, PatchDeployError> {
    let live = read_live(client).await.map_err(PatchDeployError::Read)?;
    let landing = Landing {
        namespace,
        before: Before::of(&live.base(namespace)),
        overlay: &Overlay::default(),
        terms,
    };
    let cluster = cluster(client).await?;
    let fleet = Live::reading(client, &live);
    sign(&fleet, cluster, landing, signer).await
}
