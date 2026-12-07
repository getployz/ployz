use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    AuthorityRefusal, MismatchField, Purpose, Signed, Statement, Timestamp,
    refusal::first_mismatch,
    scope::Ask,
    trusted_key::{CredentialId, TrustedKey, TrustedKeys},
};
use crate::{
    DeviceCode, DeviceKey, MachineId, RecoveryRecipient, SealingPublicKey, WireGuardPublicKey,
};

pub const MAX_LIFETIME_SECONDS: u64 = 600;
const CLOCK_SKEW_SECONDS: u64 = 60;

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
    pub holder: HolderRef,
    pub recipient: RecoveryRecipient,
    pub sealing_key: SealingPublicKey,
    pub issued_at: UnixSeconds,
    pub expires_at: UnixSeconds,
}

impl Statement for RecoveryDeclaration {
    const PURPOSE: Purpose = Purpose::Recovery;
    const TAKES_ASSERTION: bool = true;
}

/// A key a Server trusts to act as a person, as a declaration names the one that signed it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HolderRef {
    Passkey { credential_id: CredentialId },
    Device { key: DeviceKey },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Declared {
    pub declaration: RecoveryDeclaration,
    pub holder: DeviceCode,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Recover {
    pub machine: MachineId,
    pub wireguard_key: WireGuardPublicKey,
    pub sealing_key: SealingPublicKey,
    pub issued_at: UnixSeconds,
    pub expires_at: UnixSeconds,
}

impl Statement for Recover {
    const PURPOSE: Purpose = Purpose::Recovery;
    const TAKES_ASSERTION: bool = true;
}

#[derive(Clone, Copy, Debug)]
pub struct RecoveryFacts<'a> {
    pub trusted: &'a TrustedKeys,
    pub sealing_key: SealingPublicKey,
    pub now: Timestamp,
}

pub fn verify_declaration(
    declaration: &Signed<RecoveryDeclaration>,
    facts: &RecoveryFacts<'_>,
) -> Result<Declared, AuthorityRefusal> {
    let (body, signer) = answered(declaration, facts.trusted)?;
    first_mismatch([
        (MismatchField::Signer, body.holder == signer.holder),
        (
            MismatchField::Cluster,
            body.sealing_key == facts.sealing_key,
        ),
    ])?;
    window(body.issued_at, body.expires_at, facts.now)?;
    Ok(Declared {
        declaration: body,
        holder: signer.code,
    })
}

pub fn verify_recover(
    recover: &Signed<Recover>,
    machine: MachineId,
    wireguard_key: WireGuardPublicKey,
    facts: &RecoveryFacts<'_>,
) -> Result<Recover, AuthorityRefusal> {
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

struct Signer {
    holder: HolderRef,
    code: DeviceCode,
}

fn answered<T: Statement>(
    signed: &Signed<T>,
    trusted: &TrustedKeys,
) -> Result<(T, Signer), AuthorityRefusal> {
    if signed.proposal.is_some() {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    }
    let approver = match signed.approvers(trusted)?.as_slice() {
        [approver] => approver.clone(),
        _ => {
            return Err(AuthorityRefusal::Mismatch {
                field: MismatchField::Signer,
            });
        }
    };
    trusted.covers(&approver, Ask::Recovery)?;
    let unknown = || AuthorityRefusal::Mismatch {
        field: MismatchField::Signer,
    };
    let signer = trusted.of(&approver).ok_or_else(unknown)?;
    let holder = match signer {
        TrustedKey::Device(key) => HolderRef::Device { key: *key },
        TrustedKey::Passkey(held) => HolderRef::Passkey {
            credential_id: held.passkey.credential_id.clone(),
        },
        TrustedKey::Grant(_) => return Err(unknown()),
    };
    let code = signer.code();
    Ok((signed.open()?, Signer { holder, code }))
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

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;
