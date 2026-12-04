//! A Git Service's source a person signs, and what a Server that built it answers.
//!
//! No image exists when a person signs a version of a Git Service, so the spec they sign
//! names the source's image token in place of an image: one repository's commit, the ref
//! the review showed it on, and the build policy. A Server builds the commit itself and
//! answers a [`SourceBuilt`], a MAC every Machine of the Cluster can check, which lets the
//! built image stand in for the token when a Machine checks the version.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use ts_rs::TS;

use super::canonical::{self, CanonicalError};
use super::rule::{BuiltImageDigest, CommitSha, PolicyDigest};
use crate::value::hex_newtype;

/// What a source's image token starts with. No registry serves it, so a Container never
/// runs the token itself.
pub const SOURCE_IMAGE_PREFIX: &str = "ployz-source@sha256:";

/// One commit of one repository a person signs a Git Service's version to build, with the
/// build policy it builds with.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SignedSource {
    pub repository_id: u64,
    /// The branch or tag the review showed. The commit must be reachable from it, or be
    /// part of a pull request of the repository.
    pub git_ref: String,
    pub commit: CommitSha,
    pub policy: PolicyDigest,
}

impl SignedSource {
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
    pub image: BuiltImageDigest,
    pub mac: SourceBuildMac,
}

impl SourceBuilt {
    /// The bytes the MAC is over: a fixed prefix, the source in canonical JSON, a newline
    /// and the image. So one build of one source in one Cluster.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] when the source has no canonical form.
    pub fn input(
        source: &SignedSource,
        image: &BuiltImageDigest,
    ) -> Result<Vec<u8>, CanonicalError> {
        let mut input = crate::separation::SOURCE_BUILD.to_vec();
        input.extend(canonical::to_canonical(source)?.as_bytes());
        input.push(b'\n');
        input.extend(image.to_string().as_bytes());
        Ok(input)
    }
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
