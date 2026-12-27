//! The versions a person's passkey signs for a Patch's Deploy in one prompt: one step of
//! one bundle per Service the Deploy starts, drafted by the client that signs, from specs it
//! read from the Servers and landed itself.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use super::{
    PayloadDigest, ServiceVersion, SignerKey,
    canonical::{CanonicalError, Timestamp, to_canonical},
    deploy::content_addressed,
    keys::OwnPrompt,
    proposal::{ProposalApproval, ProposalRef, ProposalStep, StepKind},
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
}

/// The bundle a passkey answers, and each step a Server is handed with it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[ts(rename = "PasskeyVersions")]
pub struct PasskeyVersions {
    pub bundle: String,
    pub steps: Vec<PasskeyVersionStep>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[ts(rename = "PasskeyVersionStep")]
pub struct PasskeyVersionStep {
    pub service: ServiceName,
    pub body: String,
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
}

impl PatchVersionsAsked {
    /// One first version of each spec, signed by the person's passkey, as one step of a
    /// bundle in the order given. A passkey's version names no parent, as a person's key
    /// signs a whole spec.
    ///
    /// # Errors
    /// Refuses before any bundle: no spec, a Service listed twice, an image not named by its
    /// digest (a build's name included), or a body with no canonical form.
    pub fn draft(self) -> Result<PasskeyVersions, PatchVersionsError> {
        if self.specs.is_empty() {
            return Err(PatchVersionsError::Empty);
        }
        let signer = SignerKey::Passkey(OwnPrompt::Passkey);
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
        let bundle = to_canonical(&ProposalApproval {
            cluster: self.cluster,
            environment: self.namespace,
            operation: self.operation,
            steps: listed,
            issued_at: self.issued_at,
            expires_at: self.expires_at,
            signer,
        })?;
        Ok(PasskeyVersions { bundle, steps })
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
