//! One signature that makes a new Volume from a restore point and moves the Services that
//! mount it onto it: a Copy step, then a version of each Service, in one bundle. A Server
//! reads each step as it reads one from any other bundle.

use super::{
    CopyStep, CopyTerms, ProposalApproval, ServiceVersion, Signed, SignerKey,
    canonical::{CanonicalError, to_canonical},
    patch_versions::{PatchVersionsError, first_version},
    proposal::{ProposalRef, ProposalStep, StepKind},
};
use crate::RequestedServiceSpec;
use crate::canonical::StepDigest;

/// What a person is asked to sign: the copy, and the whole spec of each Service that mounts
/// the Volume it makes.
#[derive(Clone, Debug)]
pub struct FillMountTerms {
    pub copy: CopyTerms,
    pub specs: Vec<RequestedServiceSpec>,
}

/// The bundle to sign and the steps that ride it.
#[derive(Clone, Debug)]
pub struct FillMountDraft {
    pub copy: CopyStep,
    pub versions: Vec<ServiceVersion>,
    pub bundle: ProposalApproval,
}

/// A signed [`FillMountDraft`], each step as a Server is handed it.
#[derive(Clone, Debug)]
pub struct FillMount {
    pub copy: CopyStep,
    pub step: Signed<CopyStep>,
    pub versions: Vec<Signed<ServiceVersion>>,
}

impl FillMountTerms {
    /// The copy as step 0 of a bundle `signer` signs, and a version of each spec after it.
    ///
    /// # Errors
    /// Refuses before any bundle what [`CopyStep::drafted`] and a Patch's versions refuse,
    /// and a spec that doesn't mount the Volume the copy makes.
    pub fn draft(&self, signer: SignerKey) -> Result<FillMountDraft, PatchVersionsError> {
        if self.specs.is_empty() {
            return Err(PatchVersionsError::Empty);
        }
        let (copy, mut bundle) = CopyStep::drafted(&self.copy, signer)?;
        let mut versions: Vec<ServiceVersion> = Vec::new();
        for (index, spec) in (1_u32..).zip(&self.specs) {
            if versions.iter().any(|version| version.service == spec.name) {
                return Err(PatchVersionsError::Twice(spec.name.clone()));
            }
            if !self.mounted_by(spec) {
                return Err(PatchVersionsError::Unmounted(spec.name.clone()));
            }
            let version = first_version(
                (self.copy.cluster, &self.copy.namespace),
                spec,
                ProposalRef {
                    operation: self.copy.operation,
                    index,
                },
                (signer, self.copy.issued_at),
            )?;
            bundle.steps.push(ProposalStep {
                index,
                kind: StepKind::Version,
                digest: StepDigest::of(&to_canonical(&version)?),
            });
            versions.push(version);
        }
        Ok(FillMountDraft {
            copy,
            versions,
            bundle,
        })
    }

    fn mounted_by(&self, spec: &RequestedServiceSpec) -> bool {
        (spec.volume_graph().mounted_volumes()).any(|volume| {
            volume.source.docker_volume_name() == Some(&self.copy.into)
                && volume.source.birth() == Some(&self.copy.birth)
        })
    }
}

impl FillMountDraft {
    /// Each step riding `bundle`, which is [`Self::bundle`] signed.
    ///
    /// # Errors
    /// Returns a step that has no canonical form.
    pub fn signed(&self, bundle: &Signed<ProposalApproval>) -> Result<FillMount, CanonicalError> {
        Ok(FillMount {
            copy: self.copy.clone(),
            step: Signed::proposed(&self.copy, bundle.clone())?,
            versions: (self.versions.iter())
                .map(|version| Signed::proposed(version, bundle.clone()))
                .collect::<Result<_, _>>()?,
        })
    }
}

#[cfg(test)]
#[path = "fill_mount_tests.rs"]
mod tests;
