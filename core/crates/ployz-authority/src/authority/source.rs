//! A Git Service's source a person signs, and what a Server that built it answers.
//!
//! No image exists when a person signs a version of a Git Service, so the spec they sign
//! names the source's image token in place of an image: one repository's commit, the ref
//! the review showed it on, and the build policy. A Server builds the commit itself and
//! answers a [`SourceBuilt`], a MAC every Machine of the Cluster can check, which lets the
//! built image stand in for the token when a Machine checks the version.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use ts_rs::TS;

use super::canonical::{self, CanonicalError};
use super::rule::{BuildPolicy, BuiltImageDigest, CommitSha, PolicyCache, PolicyDigest};
use super::rule_draft::RuleSourceView;
use crate::value::hex_newtype;
use crate::{RequestedServiceSpec, ServiceName};

/// What a source's image token starts with. No registry serves it, so a Container never
/// runs the token itself.
pub const SOURCE_IMAGE_PREFIX: &str = "ployz-source@sha256:";

/// One commit of one repository a person signs a Git Service's version to build, with the
/// build policy it builds with.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SignedSource {
    pub repository_id: u64,
    /// `owner/name`, as the review showed it. A Server builds only while GitHub names
    /// `repository_id` so.
    pub repository: String,
    /// The branch or tag the review showed. The commit must be reachable from it, or be
    /// part of a pull request of the repository.
    pub git_ref: String,
    pub commit: CommitSha,
    pub policy: PolicyDigest,
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("{0}'s branch is disconnected. Connect it, then deploy again.")]
    Disconnected(ServiceName),
    #[error("A source has no canonical form. Nothing signed.")]
    Canonical(#[from] CanonicalError),
}

impl SignedSource {
    /// `commit` of the branch `view` builds from, with the build policy a Server builds
    /// `spec` with: no platforms, which the Server picks, and no cache.
    ///
    /// # Errors
    /// Refuses a disconnected branch, and a policy with no canonical form.
    pub fn of(
        view: &RuleSourceView,
        spec: &RequestedServiceSpec,
        commit: CommitSha,
    ) -> Result<Self, SourceError> {
        let git_ref =
            (view.branch.clone()).ok_or_else(|| SourceError::Disconnected(view.service.clone()))?;
        let policy = BuildPolicy::derive(
            &view.root_dir,
            &view.build,
            spec,
            BTreeSet::new(),
            PolicyCache::Off,
        );
        Ok(Self {
            repository_id: view.repository_id,
            repository: view.repository.clone(),
            git_ref,
            commit,
            policy: PolicyDigest::of(&policy)?,
        })
    }

    /// The image the spec a version signs names in place of a built image:
    /// [`SOURCE_IMAGE_PREFIX`] and the SHA-256 of this source in canonical JSON.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] when the source has no canonical form, such as a
    /// repository ID above 2^53 - 1.
    pub fn image(&self) -> Result<String, CanonicalError> {
        let mut image = SOURCE_IMAGE_PREFIX.to_owned();
        for byte in Sha256::digest(canonical::to_canonical(self)?) {
            write!(image, "{byte:02x}").expect("writing to a String cannot fail");
        }
        Ok(image)
    }
}

/// A source as the person reads it before signing: the repository by name, beside what
/// they sign.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct ReviewedSource {
    /// `owner/name`.
    pub repository: String,
    pub source: SignedSource,
}

hex_newtype!(
    /// HMAC-SHA256, under a key every Machine of the Cluster derives from its Sealing Key
    /// and nothing else can, over [`SourceBuilt::input`]. Only a Server that built the
    /// source itself makes one.
    SourceBuildMac, "source build", 32, "", "64 lowercase hex digits"
);

/// A Server's answer for a source it fetched from GitHub and built itself: the image it
/// built, and the MAC that binds the two.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SourceBuilt {
    pub source: SignedSource,
    pub namespace: crate::Namespace,
    /// The Sealed values the build read, which a container of the image must carry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sealed: Option<super::SealedDigest>,
    pub image: BuiltImageDigest,
    pub mac: SourceBuildMac,
}

impl SourceBuilt {
    /// The bytes the MAC is over: a fixed prefix, the source in canonical JSON, a newline,
    /// the Namespace, a newline, the Sealed digest or nothing, a newline and the image.
    /// So one build of one source with one set of Sealed values for one Namespace in one
    /// Cluster.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] when the source has no canonical form.
    pub fn input(
        source: &SignedSource,
        namespace: &crate::Namespace,
        sealed: Option<&super::SealedDigest>,
        image: &BuiltImageDigest,
    ) -> Result<Vec<u8>, CanonicalError> {
        let mut input = crate::separation::SOURCE_BUILD.to_vec();
        input.extend(canonical::to_canonical(source)?.as_bytes());
        input.push(b'\n');
        input.extend(namespace.as_str().as_bytes());
        input.push(b'\n');
        if let Some(sealed) = sealed {
            input.extend(sealed.to_string().as_bytes());
        }
        input.push(b'\n');
        input.extend(image.to_string().as_bytes());
        Ok(input)
    }
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
