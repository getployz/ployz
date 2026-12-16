use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{
        Approver, OwnPrompt, OwnSession, Purpose, Signed, SignerKey, SigningPublicKey, Statement,
    },
    open::the_signer,
    receipt::{self, ReceiptProof, ReceiptTrust, Receipted},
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

impl VersionBodyDigest {
    #[must_use]
    pub fn of_body(body: &str) -> Self {
        Self(Sha256::digest(body.as_bytes()).into())
    }
}

impl SessionAdmission {
    /// `version`'s, when a session signed it or the bundle it rides in.
    #[must_use]
    pub fn of(version: &Signed<ServiceVersion>) -> Option<Self> {
        let grant = (version.session.as_deref())
            .or_else(|| version.proposal.as_deref()?.session.as_deref())?;
        Some(Self {
            grant: GrantDigest::of(grant),
            version: VersionBodyDigest::of_body(&version.body),
        })
    }
}

hex_newtype!(
    SignedBodyDigest,
    "signed body digest",
    32,
    "",
    "64 lowercase hex digits"
);

impl SignedBodyDigest {
    #[must_use]
    pub fn of(body: &str) -> Self {
        Self(Sha256::digest(body.as_bytes()).into())
    }
}

/// One body a session's key signed, as a Server that saw it while the session was live
/// keeps it: a statement alone, or the bundle its step rides in.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SessionWitness {
    pub grant: GrantDigest,
    pub signed: SignedBodyDigest,
}

impl SessionWitness {
    /// `statement`'s, when a session signed it or the bundle it rides in.
    #[must_use]
    pub fn of<T>(statement: &Signed<T>) -> Option<Self> {
        let (grant, body) = session_signed(statement)?;
        Some(Self {
            grant: GrantDigest::of(grant),
            signed: SignedBodyDigest::of(body),
        })
    }
}

fn session_signed<T>(statement: &Signed<T>) -> Option<(&Signed<SessionGrant>, &str)> {
    match (&statement.session, &statement.proposal) {
        (Some(grant), _) => Some((grant, &statement.body)),
        (None, Some(bundle)) => Some((bundle.session.as_ref()?, &bundle.body)),
        (None, None) => None,
    }
}

/// A session whose grant a trusted passkey answered, as the key that signed a statement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InSession {
    pub passkey: DeviceCode,
    pub grant: SessionGrant,
    pub digest: GrantDigest,
    pub signed: SignedBodyDigest,
    /// The time the statement it signed says it was signed, `None` for one that names no
    /// time of its own, such as a step whose bundle's time holds for it.
    pub at: Option<Timestamp>,
    /// The receipt the statement carries for its own purpose, which stands for it only once
    /// the session is no longer live.
    pub receipt: Option<Evidence>,
}

/// A receipt as a signed statement carries it, with the version an admission names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Evidence {
    Witness(ReceiptProof),
    Admission {
        proof: ReceiptProof,
        version: VersionBodyDigest,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionClock {
    pub cluster: SealingPublicKey,
    pub now: Timestamp,
    pub ended: Vec<GrantDigest>,
    /// The Members whose receipts this Server takes now. `None` takes none.
    pub receipts: Option<ReceiptTrust>,
}

impl SessionClock {
    #[must_use]
    pub const fn unwitnessed(cluster: SealingPublicKey, now: Timestamp) -> Self {
        Self {
            cluster,
            now,
            ended: Vec::new(),
            receipts: None,
        }
    }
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
        signed: SignedBodyDigest::of(&grant.body),
        grant: body,
        at: None,
        receipt: None,
    })
}

impl InSession {
    pub(super) fn holds(&self, clock: Option<&SessionClock>) -> Result<(), AuthorityRefusal> {
        let clock = clock.ok_or(AuthorityRefusal::SessionNotTaken)?;
        first_mismatch([(MismatchField::Cluster, self.grant.cluster == clock.cluster)])?;
        if let Err(refusal) = self.live(clock)
            && !self.receipt_holds(clock)
        {
            return Err(refusal);
        }
        first_mismatch([(
            MismatchField::SessionTime,
            self.at
                .is_none_or(|at| self.grant.issued_at <= at && at <= self.grant.expires_at),
        )])
    }
}

impl InSession {
    /// When a Member this Server trusts now says it saw this exact signature, or admitted
    /// this exact version, as the receipt carried for the statement's own purpose proves.
    /// The receipt answers for this one session's window, never for the clock as a whole.
    #[must_use]
    pub fn receipted_at(&self, clock: &SessionClock) -> Option<Timestamp> {
        let trust = clock.receipts.as_ref()?;
        if trust.installation.cluster != clock.cluster || self.grant.cluster != clock.cluster {
            return None;
        }
        let witness = self.witness();
        let (proof, receipted) = match self.receipt? {
            Evidence::Witness(proof) => (proof, Receipted::Witness(witness)),
            Evidence::Admission { proof, version } => {
                (proof, Receipted::Admission { witness, version })
            }
        };
        receipt::verify(&proof, receipted, trust)
    }

    /// Whether the receipt carried for this statement proves a trusted Member saw it inside
    /// the session's window.
    #[must_use]
    pub fn receipt_holds(&self, clock: &SessionClock) -> bool {
        self.receipted_at(clock).is_some_and(|at| {
            validity::verify_strict(self.grant.issued_at, self.grant.expires_at, at).is_ok()
        })
    }

    #[must_use]
    pub const fn witness(&self) -> SessionWitness {
        SessionWitness {
            grant: self.digest,
            signed: self.signed,
        }
    }

    pub fn live(&self, clock: &SessionClock) -> Result<(), AuthorityRefusal> {
        if clock.ended.contains(&self.digest) {
            return Err(AuthorityRefusal::SessionEnded);
        }
        let Err(refusal) =
            validity::verify_strict(self.grant.issued_at, self.grant.expires_at, clock.now)
        else {
            return Ok(());
        };
        if let AuthorityRefusal::Mismatch {
            field: MismatchField::IssueTime,
        } = refusal
        {
            return Err(AuthorityRefusal::SessionNotStarted);
        }
        Err(refusal)
    }
}

/// What a session signed in `statement`, when its session is live on `clock`: what a
/// Member keeps so the statement stands after the session.
///
/// # Errors
/// Returns the signature's refusal, a mismatch naming the session for a statement no
/// session signed, and the session's own refusal from [`InSession::live`].
pub fn witness<T: Statement>(
    statement: &Signed<T>,
    trusted: &TrustedKeys,
    clock: &SessionClock,
) -> Result<SessionWitness, AuthorityRefusal> {
    let held = statement
        .approvers(trusted)?
        .into_iter()
        .find_map(|approver| match approver {
            Approver::Session(held) => Some(held),
            Approver::Signing(_) | Approver::Passkey(_) => None,
        })
        .ok_or(AuthorityRefusal::Mismatch {
            field: MismatchField::Session,
        })?;
    first_mismatch([(MismatchField::Cluster, held.grant.cluster == clock.cluster)])?;
    held.live(clock)?;
    Ok(held.witness())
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
