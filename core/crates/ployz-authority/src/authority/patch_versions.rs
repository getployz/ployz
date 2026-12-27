//! The versions a person's passkey signs for a Patch's Deploy in one prompt: one step of
//! one bundle per Service the Deploy starts, drafted by the client that signs, from specs it
//! read from the Servers and landed itself.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use super::{
    PayloadDigest, ServiceVersion, SignerKey,
    canonical::{CanonicalError, Timestamp, to_canonical},
    deploy::content_addressed,
    keys::OwnPrompt,
    proposal::{ProposalApproval, ProposalRef, ProposalStep, StepKind},
    rule_draft::{RuleDraftError, RuleSummary},
    rule_renewal::RulesAsked,
};
use crate::canonical::StepDigest;
use crate::{Namespace, OperationId, RequestedServiceSpec, SealingPublicKey, ServiceName};

/// What a passkey is asked to sign: a version of each of `specs` in `namespace`, under
/// `operation`, open from `issued_at` to `expires_at`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchVersionsAsked {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub specs: Vec<RequestedServiceSpec>,
    pub operation: OperationId,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    /// What the automatic deploy rules signed beside the versions are drafted from.
    #[serde(default)]
    pub rules: Option<RulesAsked>,
}

/// The bundle a passkey answers, and each step a Server is handed with it.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[ts(rename = "PasskeyVersions")]
pub struct PasskeyVersions {
    pub bundle: String,
    pub steps: Vec<PasskeyVersionStep>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<PasskeyRuleStep>>")]
    pub rules: Vec<PasskeyRuleStep>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[ts(rename = "PasskeyVersionStep")]
pub struct PasskeyVersionStep {
    pub service: ServiceName,
    pub body: String,
}

/// An automatic deploy rule the passkey signs, with the specs a Server holds beside it.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[ts(rename = "PasskeyRuleStep")]
pub struct PasskeyRuleStep {
    pub body: String,
    pub templates: BTreeMap<ServiceName, RequestedServiceSpec>,
    pub summary: RuleSummary,
}

#[derive(Debug, Error)]
pub enum PatchVersionsError {
    #[error("No service to sign. Nothing signed.")]
    Empty,
    #[error("{0} is listed twice. Nothing signed.")]
    Twice(ServiceName),
    #[error("{0} runs an image not named by its digest. Pin it to one first. Nothing signed.")]
    Unpinned(ServiceName),
    #[error("{0} doesn't mount the new volume. Nothing signed.")]
    Unmounted(ServiceName),
    #[error("A version has no canonical form. Nothing signed.")]
    Canonical(#[from] CanonicalError),
    #[error(transparent)]
    Rule(#[from] RuleDraftError),
}

impl PatchVersionsAsked {
    /// One first version of each spec, signed by the person's passkey, as one step of a
    /// bundle in the order given, then each rule [`RulesAsked::draft`] asks to sign. A
    /// passkey's version names no parent, as a person's key signs a whole spec.
    ///
    /// # Errors
    /// Refuses before any bundle: no spec and no rules asked about, a Service listed twice, an image not named
    /// by its digest (a build's name included), a rule that can't be drafted, or a body with
    /// no canonical form.
    pub fn draft(self) -> Result<PasskeyVersions, PatchVersionsError> {
        let signer = SignerKey::Passkey(OwnPrompt::Passkey);
        let signing = match &self.rules {
            Some(asked) => asked.draft(
                (self.cluster, &self.namespace),
                &self.specs,
                (self.issued_at, signer),
            )?,
            None => Vec::new(),
        };
        if self.specs.is_empty() && self.rules.is_none() {
            return Err(PatchVersionsError::Empty);
        }
        let mut listed = Vec::new();
        let mut steps: Vec<PasskeyVersionStep> = Vec::new();
        for (index, spec) in (0_u32..).zip(&self.specs) {
            if steps.iter().any(|step| step.service == spec.name) {
                return Err(PatchVersionsError::Twice(spec.name.clone()));
            }
            let body = to_canonical(&first_version(
                (self.cluster, &self.namespace),
                spec,
                ProposalRef {
                    operation: self.operation,
                    index,
                },
                (signer, self.issued_at),
            )?)?;
            listed.push(ProposalStep {
                index,
                kind: StepKind::Version,
                digest: StepDigest::of(&body),
            });
            steps.push(PasskeyVersionStep {
                service: spec.name.clone(),
                body,
            });
        }
        let mut rules = Vec::new();
        for (index, mut sign) in (0_u32..).skip(steps.len()).zip(signing) {
            sign.rule.proposal = Some(ProposalRef {
                operation: self.operation,
                index,
            });
            let body = to_canonical(&sign.rule)?;
            listed.push(ProposalStep {
                index,
                kind: StepKind::Source,
                digest: StepDigest::of(&body),
            });
            rules.push(PasskeyRuleStep {
                body,
                templates: sign.templates,
                summary: sign.summary,
            });
        }
        let bundle = to_canonical(&ProposalApproval {
            cluster: self.cluster,
            environment: self.namespace,
            operation: self.operation,
            steps: listed,
            issued_at: self.issued_at,
            expires_at: self.expires_at,
            signer,
        })?;
        Ok(PasskeyVersions {
            bundle,
            steps,
            rules,
        })
    }
}

/// A version of `spec` that names no parent, as the step `proposal` of a bundle `signer`
/// signs.
pub(super) fn first_version(
    (cluster, namespace): (SealingPublicKey, &Namespace),
    spec: &RequestedServiceSpec,
    proposal: ProposalRef,
    (signer, signed_at): (SignerKey, Timestamp),
) -> Result<ServiceVersion, PatchVersionsError> {
    // A built image signs only by the digest a verified build bound it to: a name alone
    // would run whatever a later push put under it.
    if !content_addressed(&spec.container.image) {
        return Err(PatchVersionsError::Unpinned(spec.name.clone()));
    }
    Ok(ServiceVersion {
        cluster,
        namespace: namespace.clone(),
        service: spec.name.clone(),
        digest: PayloadDigest::of(spec, namespace)?,
        signed_at,
        signer,
        proposal: Some(proposal),
        forget_older: false,
        parent: None,
        from: None,
    })
}

#[cfg(test)]
#[path = "patch_versions_tests.rs"]
mod tests;
