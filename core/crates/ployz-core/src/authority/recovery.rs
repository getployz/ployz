//! What a passkey signs to recover the Cluster's Sealing Key: a declaration of the recovery
//! key a Machine copies the Sealing Key to, and a recovery that hands the Sealing Key to one
//! Machine that awaits it. Exactly one trusted passkey answers each, for at most ten minutes.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    Approver, AuthorityRefusal, MismatchField, Purpose, Signed, Statement, Timestamp,
    refusal::first_mismatch,
    scope::Ask,
    trusted_key::{CredentialId, TrustedKeys, TrustedPasskey},
};
use crate::{MachineId, PasskeyRecoveryKey, SealingPublicKey, WireGuardPublicKey};

/// The longest a recovery statement is valid for.
pub const MAX_LIFETIME_SECONDS: u64 = 600;
const CLOCK_SKEW_SECONDS: u64 = 60;

/// Seconds since the Unix epoch.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "number")]
pub struct UnixSeconds(u64);

impl UnixSeconds {
    #[must_use]
    pub const fn from_secs(seconds: u64) -> Self {
        Self(seconds)
    }

    #[must_use]
    pub const fn as_secs(self) -> u64 {
        self.0
    }

    #[must_use]
    pub const fn of(at: Timestamp) -> Self {
        Self(at.as_millis() / 1000)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecoveryDeclaration {
    pub passkey: CredentialId,
    pub recipient: PasskeyRecoveryKey,
    pub sealing_key: SealingPublicKey,
    pub issued_at: UnixSeconds,
    pub expires_at: UnixSeconds,
}

impl Statement for RecoveryDeclaration {
    const PURPOSE: Purpose = Purpose::Recovery;
    const TAKES_ASSERTION: bool = true;
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct PasskeyRecover {
    pub machine: MachineId,
    pub wireguard_key: WireGuardPublicKey,
    pub sealing_key: SealingPublicKey,
    pub issued_at: UnixSeconds,
    pub expires_at: UnixSeconds,
}

impl Statement for PasskeyRecover {
    const PURPOSE: Purpose = Purpose::Recovery;
    const TAKES_ASSERTION: bool = true;
}

/// What a Machine knows when it checks a recovery statement.
#[derive(Clone, Copy, Debug)]
pub struct RecoveryFacts<'a> {
    pub trusted: &'a TrustedKeys,
    pub sealing_key: SealingPublicKey,
    pub now: Timestamp,
}

/// Check `declaration` asks this Machine for a copy of the Sealing Key it holds now.
///
/// # Errors
/// Returns the first [`AuthorityRefusal`] found: anything but one trusted passkey's own
/// answer, a body naming another passkey or Sealing Key, or a window that doesn't hold.
pub fn verify_declaration(
    declaration: &Signed<RecoveryDeclaration>,
    facts: &RecoveryFacts<'_>,
) -> Result<RecoveryDeclaration, AuthorityRefusal> {
    let (body, passkey) = answered(declaration, facts.trusted)?;
    first_mismatch([
        (
            MismatchField::Passkey,
            body.passkey == passkey.passkey.credential_id,
        ),
        (
            MismatchField::Cluster,
            body.sealing_key == facts.sealing_key,
        ),
    ])?;
    window(body.issued_at, body.expires_at, facts.now)?;
    Ok(body)
}

/// Check `recover` hands the Sealing Key this Machine awaits to `machine`, whose WireGuard
/// key is `wireguard_key`, now.
///
/// # Errors
/// Returns the first [`AuthorityRefusal`] found: anything but one trusted passkey's own
/// answer, a body naming another Machine, WireGuard key or Sealing Key, or a window that
/// doesn't hold.
pub fn verify_recover(
    recover: &Signed<PasskeyRecover>,
    machine: MachineId,
    wireguard_key: WireGuardPublicKey,
    facts: &RecoveryFacts<'_>,
) -> Result<PasskeyRecover, AuthorityRefusal> {
    let (body, _) = answered(recover, facts.trusted)?;
    first_mismatch([
        (MismatchField::ThisMachine, body.machine == machine),
        (
            MismatchField::SealingRecipient,
            body.wireguard_key == wireguard_key,
        ),
        (
            MismatchField::Cluster,
            body.sealing_key == facts.sealing_key,
        ),
    ])?;
    window(body.issued_at, body.expires_at, facts.now)?;
    Ok(body)
}

fn answered<'a, T: Statement>(
    signed: &Signed<T>,
    trusted: &'a TrustedKeys,
) -> Result<(T, &'a TrustedPasskey), AuthorityRefusal> {
    if !signed.signatures.is_empty() {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Signer,
        });
    }
    if signed.proposal.is_some() {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    }
    let assertion = match signed.assertions.as_slice() {
        [] => {
            return Err(AuthorityRefusal::Unsigned {
                purpose: T::PURPOSE,
            });
        }
        [assertion] => assertion,
        [_, _, ..] => {
            return Err(AuthorityRefusal::Mismatch {
                field: MismatchField::Passkey,
            });
        }
    };
    let passkey = trusted.passkey_approval(assertion, &signed.challenge())?;
    trusted.covers(&Approver::Passkey(passkey.passkey.code()), Ask::Recovery)?;
    Ok((signed.open()?, passkey))
}

fn window(
    issued_at: UnixSeconds,
    expires_at: UnixSeconds,
    now: Timestamp,
) -> Result<(), AuthorityRefusal> {
    let now = UnixSeconds::of(now).0;
    if expires_at < issued_at || expires_at.0 - issued_at.0 > MAX_LIFETIME_SECONDS {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Lifetime,
        });
    }
    if issued_at.0 > now.saturating_add(CLOCK_SKEW_SECONDS) {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::IssueTime,
        });
    }
    if now > expires_at.0 {
        return Err(AuthorityRefusal::Expired);
    }
    Ok(())
}
