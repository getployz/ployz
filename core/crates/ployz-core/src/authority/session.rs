use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{
        Approver, OwnPrompt, OwnSession, Purpose, Signed, SignerKey, SigningPublicKey, Statement,
    },
    open::the_signer,
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    trusted_key::TrustedKeys,
    validity::{self, MAX_LIFETIME_MILLIS},
    version::ServiceVersion,
};
use crate::{DeviceCode, SealingPublicKey, value::hex_newtype};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SessionGrant {
    pub cluster: SealingPublicKey,
    pub key: SigningPublicKey,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    pub signer: OwnPrompt,
}

impl Statement for SessionGrant {
    const PURPOSE: Purpose = Purpose::Session;
    const TAKES_ASSERTION: bool = true;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SessionTerms {
    pub cluster: SealingPublicKey,
    pub key: SigningPublicKey,
    pub issued_at: Timestamp,
}

impl SessionGrant {
    #[must_use]
    pub fn drafted(terms: &SessionTerms) -> Self {
        Self {
            cluster: terms.cluster,
            key: terms.key,
            issued_at: terms.issued_at,
            expires_at: terms.issued_at.plus(MAX_LIFETIME_MILLIS),
            signer: OwnPrompt::Passkey,
        }
    }
}

hex_newtype!(
    /// SHA-256 of a session grant's canonical body, written as 64 lowercase hex digits.
    GrantDigest, "session grant digest", 32, "", "64 lowercase hex digits"
);

impl GrantDigest {
    #[must_use]
    pub fn of(grant: &Signed<SessionGrant>) -> Self {
        Self(Sha256::digest(grant.body.as_bytes()).into())
    }
}

hex_newtype!(
    /// SHA-256 of a signed version's body, written as 64 lowercase hex digits.
    VersionBodyDigest, "version body digest", 32, "", "64 lowercase hex digits"
);

/// A session-signed version as Servers keep its admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SessionAdmission {
    pub grant: GrantDigest,
    pub version: VersionBodyDigest,
}

impl SessionAdmission {
    /// `version`'s, when a session signed it or the bundle it rides in.
    #[must_use]
    pub fn of(version: &Signed<ServiceVersion>) -> Option<Self> {
        let grant = (version.session.as_deref())
            .or_else(|| version.proposal.as_deref()?.session.as_deref())?;
        Some(Self {
            grant: GrantDigest::of(grant),
            version: VersionBodyDigest(Sha256::digest(version.body.as_bytes()).into()),
        })
    }
}

/// A session whose grant a trusted passkey answered, as the key that signed a statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InSession {
    pub passkey: DeviceCode,
    pub grant: SessionGrant,
    pub digest: GrantDigest,
    /// The time the statement it signed says it was signed, `None` for one that names no
    /// time of its own, such as a step whose bundle's time holds for it.
    pub at: Option<Timestamp>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionClock {
    pub cluster: SealingPublicKey,
    pub now: Timestamp,
    pub ended: Vec<GrantDigest>,
}

pub(super) fn open_grant(
    grant: &Signed<SessionGrant>,
    trusted: &TrustedKeys,
) -> Result<InSession, AuthorityRefusal> {
    first_mismatch([(
        MismatchField::Session,
        grant.signatures.is_empty() && grant.proposal.is_none() && grant.session.is_none(),
    )])?;
    let approvers = grant.approvers(trusted)?;
    let body = grant.open()?;
    let Approver::Passkey(passkey) = the_signer(approvers, SignerKey::Passkey(body.signer))? else {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Signer,
        });
    };
    Ok(InSession {
        passkey,
        digest: GrantDigest::of(grant),
        grant: body,
        at: None,
    })
}

impl InSession {
    pub(super) fn holds(&self, clock: Option<&SessionClock>) -> Result<(), AuthorityRefusal> {
        let clock = clock.ok_or(AuthorityRefusal::SessionNotTaken)?;
        first_mismatch([(MismatchField::Cluster, self.grant.cluster == clock.cluster)])?;
        if clock.ended.contains(&self.digest) {
            return Err(AuthorityRefusal::SessionEnded);
        }
        if let Err(refusal) =
            validity::verify_strict(self.grant.issued_at, self.grant.expires_at, clock.now)
        {
            if let AuthorityRefusal::Mismatch {
                field: MismatchField::IssueTime,
            } = refusal
            {
                return Err(AuthorityRefusal::SessionNotStarted);
            }
            return Err(refusal);
        }
        first_mismatch([(
            MismatchField::SessionTime,
            self.at
                .is_none_or(|at| self.grant.issued_at <= at && at <= self.grant.expires_at),
        )])
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct EndSession {
    pub grant: GrantDigest,
    pub signer: OwnSession,
}

impl Statement for EndSession {
    const PURPOSE: Purpose = Purpose::Session;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ending {
    Keep {
        grant: GrantDigest,
        expires_at: Timestamp,
    },
    Over,
}

/// Check `end` lets this Machine end the session it names: signed by that session's key
/// under a grant a passkey trusted here answered for this Cluster. A session already over
/// or already ended is answered the same as a first End, so a resend changes nothing.
///
/// # Errors
/// Returns the grant's or signature's refusal, a mismatch naming the signer or the session
/// for an End its own session's key didn't sign, the Cluster for another Cluster's grant,
/// and the lifetime or issue time for a grant no Machine takes.
pub fn verify_end(
    end: &Signed<EndSession>,
    trusted: &TrustedKeys,
    clock: &SessionClock,
) -> Result<Ending, AuthorityRefusal> {
    let approvers = end.approvers(trusted)?;
    let body = end.open()?;
    let Approver::Session(held) = the_signer(approvers, SignerKey::Session(body.signer))? else {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Signer,
        });
    };
    first_mismatch([
        (MismatchField::Session, held.digest == body.grant),
        (MismatchField::Cluster, held.grant.cluster == clock.cluster),
    ])?;
    match validity::verify_strict(held.grant.issued_at, held.grant.expires_at, clock.now) {
        Ok(())
        | Err(AuthorityRefusal::Mismatch {
            field: MismatchField::IssueTime,
        }) => Ok(Ending::Keep {
            grant: held.digest,
            expires_at: held.grant.expires_at,
        }),
        Err(AuthorityRefusal::Expired) => Ok(Ending::Over),
        Err(refusal) => Err(refusal),
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
