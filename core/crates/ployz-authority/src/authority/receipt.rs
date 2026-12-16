//! A Server's portable word that a session's signature reached it in time.
//!
//! A witness says the Server verified a session-signed statement or bundle while the
//! session was live. An admission says it recorded one exact version under such a session.
//! Each travels as a 96-byte proof beside the signed work: a 24-byte issuer hint, the
//! issuer's 8-byte clock reading and its 64-byte Ed25519 signature with the Waypost key of
//! the Member it is. A receiver rebuilds what was signed from the work in hand and its own
//! trust, so the proof alone names nothing and widens nothing.

use ipnet::Ipv4Net;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use ts_rs::TS;

use super::{
    canonical::{self, Timestamp},
    join::Member,
    keys::{Signer, SigningPublicKey},
    session::{SessionWitness, VersionBodyDigest},
};
use crate::{MachineId, SealingPublicKey, value::hex_newtype};

const SIGNING: &[u8] = b"ployz-receipt/v1\n";
const HINT: &[u8] = b"ployz-receipt-issuer/v1\n";
const HINT_LEN: usize = 24;
const AT_LEN: usize = 8;

hex_newtype!(
    /// A receipt's issuer hint, clock reading and signature, 96 bytes as 192 lowercase hex
    /// digits.
    ReceiptProof, "receipt", 96, "", "192 lowercase hex digits"
);

impl ReceiptProof {
    /// The issuer's clock reading when it issued this receipt. Unverified until
    /// [`verify`] passes.
    #[must_use]
    pub fn claimed_at(&self) -> Option<Timestamp> {
        let (_, rest) = self.0.split_at(HINT_LEN);
        let (at, _) = rest.split_at(AT_LEN);
        Timestamp::from_millis(u64::from_be_bytes(at.try_into().ok()?)).ok()
    }

    fn hint(&self) -> &[u8] {
        self.0.split_at(HINT_LEN).0
    }

    fn signature(&self) -> Option<[u8; 64]> {
        self.0.split_at(HINT_LEN + AT_LEN).1.try_into().ok()
    }
}

/// Which question a receipt answers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptPurpose {
    /// A session-signed statement or bundle verified while its session was live.
    Witness,
    /// One exact version admitted and recorded while its session was live.
    Admission,
}

/// What a receipt is about, rebuilt from the signed work in hand.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Receipted {
    Witness(SessionWitness),
    Admission {
        witness: SessionWitness,
        version: VersionBodyDigest,
    },
}

impl Receipted {
    #[must_use]
    pub const fn purpose(self) -> ReceiptPurpose {
        match self {
            Self::Witness(_) => ReceiptPurpose::Witness,
            Self::Admission { .. } => ReceiptPurpose::Admission,
        }
    }
}

/// The installation a receipt belongs to, as its roster names it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Installation {
    pub root: MachineId,
    #[ts(type = "string")]
    pub network: Ipv4Net,
    pub cluster: SealingPublicKey,
}

/// What a receiver checks a receipt against: its own installation and the Members it
/// trusts to issue one now. A Member removed since the receipt was issued is absent, so
/// its receipts no longer verify.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ReceiptTrust {
    pub installation: Installation,
    pub issuers: Vec<Member>,
}

#[derive(Serialize)]
struct Terms<'a> {
    purpose: ReceiptPurpose,
    issuer: &'a Member,
    root: MachineId,
    network: Ipv4Net,
    cluster: SealingPublicKey,
    grant: super::GrantDigest,
    signed: super::SignedBodyDigest,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<VersionBodyDigest>,
    at: Timestamp,
}

fn signing_input(
    receipted: Receipted,
    installation: Installation,
    issuer: &Member,
    at: Timestamp,
) -> Option<Vec<u8>> {
    let (witness, version) = match receipted {
        Receipted::Witness(witness) => (witness, None),
        Receipted::Admission { witness, version } => (witness, Some(version)),
    };
    let purpose = receipted.purpose();
    let terms = canonical::to_canonical(&Terms {
        purpose,
        issuer,
        root: installation.root,
        network: installation.network,
        cluster: installation.cluster,
        grant: witness.grant,
        signed: witness.signed,
        version,
        at,
    })
    .ok()?;
    let purpose = match purpose {
        ReceiptPurpose::Witness => "witness",
        ReceiptPurpose::Admission => "admission",
    };
    let mut input = Vec::with_capacity(SIGNING.len() + purpose.len() + 1 + terms.len());
    input.extend_from_slice(SIGNING);
    input.extend_from_slice(purpose.as_bytes());
    input.push(b'\n');
    input.extend_from_slice(terms.as_bytes());
    Some(input)
}

fn hint(issuer: &Member) -> Option<[u8; HINT_LEN]> {
    let member = canonical::to_canonical(issuer).ok()?;
    let digest = Sha256::new()
        .chain_update(HINT)
        .chain_update(member.as_bytes())
        .finalize();
    digest.get(..HINT_LEN)?.try_into().ok()
}

/// `issuer`'s receipt for `receipted` at `at`, signed by `signer`, its Waypost key. The
/// caller has verified the session live and kept `at` before it issues.
#[must_use]
pub fn issue(
    receipted: Receipted,
    installation: Installation,
    issuer: &Member,
    signer: &Signer,
    at: Timestamp,
) -> Option<ReceiptProof> {
    if signer.public() != SigningPublicKey::from_bytes(issuer.waypost_key.0) {
        return None;
    }
    let signature = signer.sign_raw(&signing_input(receipted, installation, issuer, at)?);
    let mut proof = [0; 96];
    let (hinted, rest) = proof.split_at_mut(HINT_LEN);
    let (stamped, signed) = rest.split_at_mut(AT_LEN);
    hinted.copy_from_slice(&hint(issuer)?);
    stamped.copy_from_slice(&at.as_millis().to_be_bytes());
    signed.copy_from_slice(&signature);
    Some(ReceiptProof(proof))
}

/// When `proof` says a Member trusted in `trust` saw `receipted`, if it verifies: exactly
/// one trusted issuer matches its hint, and that issuer's Waypost key signed this purpose
/// and subject in this installation at the time the proof names.
#[must_use]
pub fn verify(
    proof: &ReceiptProof,
    receipted: Receipted,
    trust: &ReceiptTrust,
) -> Option<Timestamp> {
    let mut matching = trust
        .issuers
        .iter()
        .filter(|issuer| hint(issuer).is_some_and(|hint| hint.as_slice() == proof.hint()));
    let issuer = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    let at = proof.claimed_at()?;
    let input = signing_input(receipted, trust.installation, issuer, at)?;
    SigningPublicKey::from_bytes(issuer.waypost_key.0)
        .verifies(&input, &proof.signature()?)
        .then_some(at)
}

#[cfg(test)]
#[path = "receipt_tests.rs"]
mod tests;
