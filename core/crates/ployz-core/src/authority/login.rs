//! A person's or Device's sign-in to one domain behind a Ployz login.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{Approver, Purpose, Signed, SignerKey, Statement},
    open::the_signer,
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::Ask,
    trusted_key::TrustedKeys,
    validity,
};
use crate::{IngressHost, SealingPublicKey, value::hex_newtype};

/// How long a sign-in stays usable after it is signed. It only has to reach the domain.
pub const LOGIN_LIFETIME_MILLIS: u64 = 2 * 60 * 1000;

hex_newtype!(
    /// The signer's random 16 bytes, which a Machine takes once.
    LoginNonce, "login nonce", 16, ""
);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct LoginApproval {
    pub cluster: SealingPublicKey,
    pub hostname: IngressHost,
    pub nonce: LoginNonce,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    pub signer: SignerKey,
}

impl Statement for LoginApproval {
    const PURPOSE: Purpose = Purpose::Workflow;
    const TAKES_ASSERTION: bool = true;
    fn signed_at(&self) -> Option<Timestamp> {
        Some(self.issued_at)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct LoginTerms {
    pub cluster: SealingPublicKey,
    pub hostname: IngressHost,
    pub nonce: LoginNonce,
    pub issued_at: Timestamp,
    pub signer: SignerKey,
}

impl LoginApproval {
    #[must_use]
    pub fn drafted(terms: &LoginTerms) -> Self {
        Self {
            cluster: terms.cluster,
            hostname: terms.hostname.clone(),
            nonce: terms.nonce,
            issued_at: terms.issued_at,
            expires_at: terms.issued_at.plus(LOGIN_LIFETIME_MILLIS),
            signer: terms.signer,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LoginFacts<'a> {
    pub trusted: &'a TrustedKeys,
    pub cluster: Option<SealingPublicKey>,
    pub hostname: &'a IngressHost,
    pub now: Timestamp,
}

/// A sign-in this Machine took: who signed it, and the nonce it must not take again
/// before `expires_at`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoginAccepted {
    pub by: Approver,
    pub nonce: LoginNonce,
    pub expires_at: Timestamp,
}

/// Check `approval` signs in to `facts.hostname` now: signed alone by a Device or
/// passkey this Machine trusts, or in a passkey's live session, for this Cluster and this
/// hostname, within two minutes. A CI or agent key never signs in.
///
/// # Errors
/// Returns the first [`AuthorityRefusal`] found: an unsigned or badly signed approval, a
/// malformed body, a signer that isn't the one the body names or may not sign in, a body
/// that rides a bundle or names another Cluster or hostname, an invalid lifetime, or an
/// expired window.
pub fn verify(
    approval: &Signed<LoginApproval>,
    facts: &LoginFacts<'_>,
) -> Result<LoginAccepted, AuthorityRefusal> {
    let approvers = approval.approvers(facts.trusted)?;
    if approval.proposal.is_some() {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    }
    let body = approval.open()?;
    let by = the_signer(approvers, body.signer)?;
    facts.trusted.covers(&by, Ask::Login)?;
    let cluster = facts.cluster.ok_or(AuthorityRefusal::NoClusterIdentity)?;
    first_mismatch([
        (MismatchField::Cluster, body.cluster == cluster),
        (MismatchField::Hostname, &body.hostname == facts.hostname),
    ])?;
    validity::verify_within(
        body.issued_at,
        body.expires_at,
        facts.now,
        LOGIN_LIFETIME_MILLIS,
    )?;
    Ok(LoginAccepted {
        by,
        nonce: body.nonce,
        expires_at: body.expires_at,
    })
}

#[cfg(test)]
#[path = "login_tests.rs"]
mod tests;
