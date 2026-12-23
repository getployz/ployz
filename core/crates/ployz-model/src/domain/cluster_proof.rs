//! How a browser or the CLI tells a Server of its Cluster from one that only reports the Cluster's
//! public key: a nonce sealed to the key for one management connection.

use std::fmt;

use rand_core::TryRngCore as _;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::value::base64_newtype;

/// The bytes of a [`ClusterProof`]: a [`ProofNonce`] sealed in one HPKE shot.
pub const CLUSTER_PROOF_LEN: usize = crate::hpke_suite::ENCAPPED_KEY_LEN + 32 + 16;

/// A fresh nonce sealed to a Cluster's Sealing Key for one management connection, which only
/// a Server holding the key opens, and only for the caller whose key it names.
#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct ClusterProof([u8; CLUSTER_PROOF_LEN]);

impl ClusterProof {
    /// `nonce` sealed to `cluster` for the caller connected under `client`.
    ///
    /// # Errors
    /// [`crate::hpke_suite::SealFailed`] when `cluster` is of low order.
    pub fn seal(
        cluster: &crate::SealingPublicKey,
        client: &super::ClientKey,
        nonce: &ProofNonce,
    ) -> Result<Self, crate::hpke_suite::SealFailed> {
        let sealed = crate::hpke_suite::seal(
            crate::hpke_suite::SealAs::Base,
            cluster.as_bytes(),
            crate::separation::CLUSTER_PROOF,
            client.as_bytes(),
            &nonce.0,
        )?;
        <[u8; CLUSTER_PROOF_LEN]>::try_from(sealed)
            .map(Self)
            .map_err(|_| crate::hpke_suite::SealFailed)
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; CLUSTER_PROOF_LEN] {
        &self.0
    }
}

impl fmt::Debug for ClusterProof {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ClusterProof(..)")
    }
}

base64_newtype!(
    ClusterProof,
    "Cluster proof",
    "80 bytes in base64",
    Fixed(80)
);

/// The 32 random bytes a [`ClusterProof`] carries, which the Server that opens it echoes.
#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct ProofNonce([u8; 32]);

impl ProofNonce {
    /// A fresh nonce from the operating system's randomness.
    ///
    /// # Panics
    /// When the operating system has no randomness to give.
    #[must_use]
    pub fn random() -> Self {
        let mut bytes = [0; 32];
        rand_core::OsRng
            .try_fill_bytes(&mut bytes)
            .expect("the operating system gives randomness");
        Self(bytes)
    }

    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for ProofNonce {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "ProofNonce({self})")
    }
}

base64_newtype!(ProofNonce, "proof nonce", "32 bytes in base64", Fixed(32));
