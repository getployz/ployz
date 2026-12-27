//! The automatic deploy rules a deploy signs with this client's key: what a person reads of
//! them first, and handing them to the Servers.

use ployz_core::authority::{
    AddedFromGithub, RuleDraftError, RuleInstall, RuleSummary, RuleToSign, RulesAsked, Signed,
    Signer, SignerKey, Timestamp,
};
use ployz_core::patch::{Base, Overlay};
use ployz_core::{MachineId, Namespace, RequestedServiceSpec, RuleId, SealingPublicKey};

use crate::connect::Client;
use crate::drive::rules::{MOST_RULES, RuleHandedOut, held};
use crate::patch::{Fleet, Live, PatchDeployError, cluster, read_live};

/// A rule this client signed, and which Servers took it.
#[derive(Debug)]
pub struct SignedRule {
    pub install: RuleInstall,
    pub summary: RuleSummary,
    pub handed_out: RuleHandedOut,
}

/// A Deploy, as the rules it signs are drafted from it.
pub(crate) struct Landing<'a> {
    pub(crate) namespace: &'a Namespace,
    /// What the Servers run now, once per distinct spec, newest first.
    pub(crate) running: Vec<RequestedServiceSpec>,
    pub(crate) overlay: &'a Overlay,
    pub(crate) added: Vec<AddedFromGithub>,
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
            running: self.running,
            removed: self.overlay.removals.iter().cloned().collect(),
            added: self.added,
            seed: RuleId::from_bytes(uuid::Uuid::new_v4().into_bytes()),
        };
        asked.draft(
            (cluster, self.namespace),
            &landing,
            (Timestamp::now(), signer),
        )
    }
}

/// Each distinct spec `base` runs, as a rule's own specs are written.
pub(crate) fn running(base: &Base) -> Vec<RequestedServiceSpec> {
    (base.services())
        .flat_map(|(.., specs)| specs)
        .map(ployz_core::ResolvedServiceSpec::to_requested)
        .collect()
}

/// Sign the rules `landing` needs and hand each to every Server, or refuse when one reached
/// none: the next push would deploy other settings than the ones just signed.
pub(crate) async fn sign<F: Fleet>(
    fleet: &F,
    cluster: SealingPublicKey,
    landing: Landing<'_>,
    signer: &Signer,
) -> Result<Vec<SignedRule>, PatchDeployError> {
    let held = fleet.rules().await.map_err(PatchDeployError::Read)?;
    let machines = fleet.every().into_iter().collect();
    let drafted = landing.draft(cluster, machines, held, SignerKey::from(signer.public()))?;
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

/// What a person reads of the rules a Deploy signs, before it signs any: `overlay` landing on
/// `base`, and `added` built from GitHub.
///
/// # Errors
/// Returns when no Server says which rules it holds, or a Service can't deploy on push.
pub async fn review(
    client: &mut Client,
    namespace: &Namespace,
    (base, overlay): (&Base, &Overlay),
    added: Vec<AddedFromGithub>,
) -> Result<Vec<RuleSummary>, PatchDeployError> {
    let machines = (client.machines().await)
        .map_err(|error| PatchDeployError::Read(crate::connect::rpc_error(error)))?
        .into_iter()
        .map(|observed| observed.machine.id)
        .collect();
    let held = held(client).await.map_err(PatchDeployError::Read)?;
    let landing = Landing {
        namespace,
        running: running(base),
        overlay,
        added,
    };
    let cluster = cluster(client).await?;
    // A summary names no signer, so none has to be at hand to read one.
    let signer = SignerKey::from(Signer::from_seed(&[0; 32]).public());
    Ok(
        (landing.draft(cluster, machines, held, signer)?.into_iter())
            .map(|rule| rule.summary)
            .collect(),
    )
}

/// Sign the rules `added` ship under and hand them to every Server. The Services start with
/// their first build, which a drive makes.
///
/// # Errors
/// As [`crate::patch::deploy`] before its first lease, and
/// [`PatchDeployError::RuleUnheld`] when no Server took one.
pub async fn cover(
    client: &mut Client,
    namespace: &Namespace,
    added: Vec<AddedFromGithub>,
    signer: &Signer,
) -> Result<Vec<SignedRule>, PatchDeployError> {
    let live = read_live(client).await.map_err(PatchDeployError::Read)?;
    let landing = Landing {
        namespace,
        running: running(&live.base(namespace)),
        overlay: &Overlay::default(),
        added,
    };
    let cluster = cluster(client).await?;
    let fleet = Live::reading(client, &live);
    sign(&fleet, cluster, landing, signer).await
}
