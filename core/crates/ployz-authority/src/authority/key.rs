//! A person's change to the keys a Machine trusts: trust one more key, edit the scope of a
//! CI or agent key, or stop trusting one for good.
//!
//! A trust widens what a Machine accepts, so it is one-shot: it rides in a bundle, holds
//! only inside the bundle's window on the Machine's floored clock, and names the Members
//! that may apply it. A trust that edits a CI or agent key's grant, or rotates it to a new
//! key, names the grant its signer read, and a Machine applies it only while it still
//! holds that grant, so a write from a stale read never lands. A removal only narrows, so
//! it has no window and may be sent again at any time. Each Machine applies a step to its
//! own record and nothing else.

use crate::canonical::StepDigest;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{Approver, Purpose, Signed, SignerKey, SigningPublicKey, Statement},
    open::{open_approval, open_one_shot},
    proposal::{ProposalRef, StepBody, StepKind},
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::{Ask, Grant, GrantKind, GrantVolume, KeyKind, KeyName, KeyScope},
    trusted_key::{Passkey, PasskeyPublicKey, TrustedKeys},
};
use crate::{
    CheckCode, ClientKey, DeviceCode, DeviceKey, MachineId, Namespace, SealingPublicKey,
    WireGuardPublicKey,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct KeyStep {
    pub cluster: SealingPublicKey,
    pub change: KeyChange,
    pub signer: SignerKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub proposal: Option<ProposalRef>,
}

impl Statement for KeyStep {
    const PURPOSE: Purpose = Purpose::Workflow;
}

impl StepBody for KeyStep {
    fn kind(&self) -> StepKind {
        StepKind::Key
    }
    fn place(&self) -> Option<ProposalRef> {
        self.proposal
    }
    fn signer(&self) -> SignerKey {
        self.signer
    }
    fn cluster(&self) -> SealingPublicKey {
        self.cluster
    }
    fn namespace(&self) -> Option<&Namespace> {
        None
    }
    fn ask(&self) -> Ask<'_> {
        Ask::Key
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KeyChange {
    /// Trust `key` on each of `members` and no other Machine, so a Server reset since the
    /// approval, which comes back with a new identity, never takes it.
    Trust {
        key: Box<NewKey>,
        members: Vec<KeyMember>,
        /// The grant this trust edits or replaces, as its signer read it. Absent for a key
        /// no Machine holds yet.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        prior: Option<Prior>,
    },
    /// Stop trusting `key` for good. A Machine that applied it never trusts the key again.
    Remove { key: KeyRef },
}

/// The `details` key a Machine's refusal of a Key step carries, naming the key, when the
/// grant its `prior` names isn't the one held there: the signer read a grant that moved
/// since, and may read again. Absent from any other refusal.
pub const GRANT_MOVED: &str = "grant_moved";

/// The grant a person read before signing a change to it. A Machine applies the change
/// only while it holds that grant as read, under its record's lock, so a narrowing or
/// rotation signed from a stale read is refused and its signer reads again.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Prior {
    /// The key the trust names holds the grant a bundle issued at `issued_at` set.
    Edit { issued_at: Timestamp },
    /// `key` holds the grant a bundle issued at `issued_at` set, and the trust's new key
    /// takes its place.
    Replace {
        key: SigningPublicKey,
        issued_at: Timestamp,
    },
}

/// A key to trust. A Device and a passkey carry no scope: they hold their kind's ceiling
/// over the whole Cluster, so no step can narrow them. A browser's or visitor's key only
/// connects, at the scope its access names, until it expires, and signs nothing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NewKey {
    Device {
        key: DeviceKey,
    },
    Passkey {
        passkey: Passkey,
    },
    Ci {
        key: SigningPublicKey,
        scope: KeyScope,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(optional, as = "Option<Vec<GrantVolume>>")]
        volumes: Vec<GrantVolume>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        name: Option<KeyName>,
    },
    Agent {
        key: SigningPublicKey,
        scope: KeyScope,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(optional, as = "Option<Vec<GrantVolume>>")]
        volumes: Vec<GrantVolume>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        name: Option<KeyName>,
    },
    Client {
        #[ts(type = "Array<number>")]
        key: ClientKey,
        access: ClientAccess,
        expires_at: Timestamp,
    },
}

/// What a browser's or visitor's key may call on each Member that trusts it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientAccess {
    /// A person's browser, for one dashboard visit.
    Browser { scope: ClientScope },
    /// Cloud's Remote MCP, which only reads.
    Visitor,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ClientScope {
    ReadOnly,
    Operator,
}

impl ClientAccess {
    /// A dashboard visit holds its person's authority no longer than the approval that
    /// trusts its key may itself live.
    pub const BROWSER_LIFETIME_MILLIS: u64 = super::validity::MAX_LIFETIME_MILLIS;
    pub const VISITOR_LIFETIME_MILLIS: u64 = 30 * 24 * 60 * 60 * 1000;

    #[must_use]
    pub const fn scope(self) -> ClientScope {
        match self {
            Self::Browser { scope } => scope,
            Self::Visitor => ClientScope::ReadOnly,
        }
    }

    #[must_use]
    pub const fn max_lifetime_millis(self) -> u64 {
        match self {
            Self::Browser { .. } => Self::BROWSER_LIFETIME_MILLIS,
            Self::Visitor => Self::VISITOR_LIFETIME_MILLIS,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Browser { .. } => "browser",
            Self::Visitor => "visitor",
        }
    }
}

/// A browser's or visitor's key a person approved on this Machine.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedClient {
    pub key: ClientKey,
    pub access: ClientAccess,
    /// When the bundle that trusted it was issued, so an older approval never replaces a
    /// newer one.
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    pub approved_by: super::trusted_key::PasskeyApprover,
}

impl TrustedClient {
    #[must_use]
    pub fn live_at(&self, now: Timestamp) -> bool {
        now < self.expires_at
    }
}

impl NewKey {
    #[must_use]
    pub fn key(&self) -> KeyRef {
        match self {
            Self::Device { key } => KeyRef::Signing { key: *key },
            Self::Passkey { passkey } => KeyRef::Passkey {
                key: passkey.public_key,
            },
            Self::Ci { key, .. } | Self::Agent { key, .. } => {
                KeyRef::Signing { key: (*key).into() }
            }
            Self::Client { key, .. } => KeyRef::Client { key: *key },
        }
    }

    /// The grant a CI or agent key holds once a bundle issued at `issued_at` trusts it.
    /// `None` for a Device or passkey.
    #[must_use]
    pub fn grant(self, issued_at: Timestamp) -> Option<Grant> {
        let (key, kind, scope, volumes, name) = match self {
            Self::Ci {
                key,
                scope,
                volumes,
                name,
            } => (key, GrantKind::Ci, scope, volumes, name),
            Self::Agent {
                key,
                scope,
                volumes,
                name,
            } => (key, GrantKind::Agent, scope, volumes, name),
            Self::Device { .. } | Self::Passkey { .. } | Self::Client { .. } => return None,
        };
        Some(Grant {
            key,
            kind,
            scope,
            volumes,
            name,
            issued_at,
        })
    }

    /// Whether a CI or agent key's scope fits its kind. A Device and a passkey always do.
    fn fits(&self) -> bool {
        match self {
            Self::Ci { scope, .. } => scope.fits(KeyKind::Ci),
            Self::Agent { scope, .. } => scope.fits(KeyKind::Agent),
            Self::Device { .. } | Self::Passkey { .. } | Self::Client { .. } => true,
        }
    }
}

/// A trusted key by its full public key, never by its code.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KeyRef {
    /// A Device's, CI or agent key's Ed25519 key. Written `device`, as Devices were the
    /// only such keys when it was named.
    #[serde(rename = "device")]
    Signing {
        key: DeviceKey,
    },
    Passkey {
        key: PasskeyPublicKey,
    },
    Client {
        #[ts(type = "Array<number>")]
        key: ClientKey,
    },
}

impl KeyRef {
    #[must_use]
    pub fn code(&self) -> DeviceCode {
        match self {
            Self::Signing { key } => key.code(),
            Self::Passkey { key } => key.code(),
            Self::Client { key } => DeviceCode::hashing(key.as_bytes()),
        }
    }
}

/// Read a list of removed keys, skipping each entry this build can't read, such as a kind
/// a newer daemon removed. A key this build can't name it can't remove either.
///
/// # Errors
/// Returns the deserializer's error when the value is not a list.
pub fn readable_keys<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<KeyRef>, D::Error> {
    Ok(Vec::<serde_json::Value>::deserialize(deserializer)?
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect())
}

/// A Member a key trust names: the Machine ID and WireGuard key its join approved.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct KeyMember {
    pub id: MachineId,
    pub public_key: WireGuardPublicKey,
}

/// A Device or passkey a person's passkey trusts from the browser: the step body each
/// Member is handed, the one-step bundle the passkey answers, each in canonical form, and
/// the key's full code, taken from the key the step names, for the person to compare.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PasskeyDeviceDraft {
    pub step: String,
    pub bundle: String,
    pub code: CheckCode,
}

impl KeyStep {
    /// Trusting the Device `key` on each of `members`, as step 0 of a bundle under
    /// `operation` that a passkey answers, open from `issued_at` to `expires_at`.
    ///
    /// # Errors
    /// Returns a body that has no canonical form.
    pub fn passkey_device(
        cluster: SealingPublicKey,
        key: DeviceKey,
        members: Vec<KeyMember>,
        operation: crate::OperationId,
        window: (Timestamp, Timestamp),
    ) -> Result<PasskeyDeviceDraft, super::canonical::CanonicalError> {
        let code = key.check_code();
        Self::passkey_trust(
            cluster,
            NewKey::Device { key },
            code,
            members,
            operation,
            window,
        )
    }

    /// Trusting another person's `passkey` on each of `members`, as [`Self::passkey_device`]
    /// trusts a Device: an owner or admin's passkey answers the bundle.
    ///
    /// # Errors
    /// Returns a body that has no canonical form.
    pub fn passkey_passkey(
        cluster: SealingPublicKey,
        passkey: Passkey,
        members: Vec<KeyMember>,
        operation: crate::OperationId,
        window: (Timestamp, Timestamp),
    ) -> Result<PasskeyDeviceDraft, super::canonical::CanonicalError> {
        let code = passkey.public_key.check_code();
        Self::passkey_trust(
            cluster,
            NewKey::Passkey { passkey },
            code,
            members,
            operation,
            window,
        )
    }

    /// Trusting a browser's or visitor's `key` with `access` on each of `members` until
    /// `key_expires_at`, as [`Self::passkey_device`] trusts a Device: the person's passkey
    /// answers the bundle, and the key only connects, at the scope `access` names.
    ///
    /// # Errors
    /// Returns a body that has no canonical form.
    pub fn passkey_client(
        cluster: SealingPublicKey,
        (key, access, key_expires_at): (ClientKey, ClientAccess, Timestamp),
        members: Vec<KeyMember>,
        operation: crate::OperationId,
        window: (Timestamp, Timestamp),
    ) -> Result<PasskeyDeviceDraft, super::canonical::CanonicalError> {
        let code = DeviceKey::from_bytes(*key.as_bytes()).check_code();
        Self::passkey_trust(
            cluster,
            NewKey::Client {
                key,
                access,
                expires_at: key_expires_at,
            },
            code,
            members,
            operation,
            window,
        )
    }

    fn passkey_trust(
        cluster: SealingPublicKey,
        key: NewKey,
        code: CheckCode,
        members: Vec<KeyMember>,
        operation: crate::OperationId,
        (issued_at, expires_at): (Timestamp, Timestamp),
    ) -> Result<PasskeyDeviceDraft, super::canonical::CanonicalError> {
        use super::proposal::{ProposalApproval, ProposalStep};
        let signer = SignerKey::Passkey(super::OwnPrompt::Passkey);
        let step = super::canonical::to_canonical(&Self {
            cluster,
            change: KeyChange::Trust {
                key: Box::new(key),
                members,
                prior: None,
            },
            signer,
            proposal: Some(ProposalRef {
                operation,
                index: 0,
            }),
        })?;
        let bundle = ProposalApproval {
            cluster,
            environment: Namespace::system(),
            operation,
            steps: vec![ProposalStep {
                index: 0,
                kind: StepKind::Key,
                digest: StepDigest::of(&step),
            }],
            issued_at,
            expires_at,
            signer,
        };
        Ok(PasskeyDeviceDraft {
            bundle: super::canonical::to_canonical(&bundle)?,
            step,
            code,
        })
    }
}

/// Removals of `keys` from every Machine of the Cluster a person's passkey answers in one
/// bundle: each step body and the bundle, in canonical form.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PasskeyRemovalDraft {
    pub steps: Vec<String>,
    pub bundle: String,
}

impl KeyStep {
    /// Removing each of `keys` for good, as the steps of one bundle under `operation` that a
    /// passkey answers.
    ///
    /// # Errors
    /// Returns a body that has no canonical form.
    pub fn passkey_removals(
        cluster: SealingPublicKey,
        keys: Vec<KeyRef>,
        operation: crate::OperationId,
        (issued_at, expires_at): (Timestamp, Timestamp),
    ) -> Result<PasskeyRemovalDraft, super::canonical::CanonicalError> {
        use super::proposal::{ProposalApproval, ProposalStep};
        let signer = SignerKey::Passkey(super::OwnPrompt::Passkey);
        let steps = (0u32..)
            .zip(keys)
            .map(|(index, key)| {
                super::canonical::to_canonical(&Self {
                    cluster,
                    change: KeyChange::Remove { key },
                    signer,
                    proposal: Some(ProposalRef { operation, index }),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let bundle = ProposalApproval {
            cluster,
            environment: Namespace::system(),
            operation,
            steps: (0u32..)
                .zip(&steps)
                .map(|(index, step)| ProposalStep {
                    index,
                    kind: StepKind::Key,
                    digest: StepDigest::of(step),
                })
                .collect(),
            issued_at,
            expires_at,
            signer,
        };
        Ok(PasskeyRemovalDraft {
            steps,
            bundle: super::canonical::to_canonical(&bundle)?,
        })
    }
}

/// What a Machine holds itself when a Key step reaches it.
#[derive(Clone, Copy, Debug)]
pub struct KeyFacts<'a> {
    pub trusted: &'a TrustedKeys,
    /// The Sealing public key this Machine holds, or `None` while it holds none.
    pub cluster: Option<SealingPublicKey>,
    pub member: KeyMember,
    /// This Machine's floored clock.
    pub now: Timestamp,
}

/// A Key step this Machine accepted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyVerified {
    /// Trust `key`, under a bundle issued at `issued_at`, over the grant `prior` names.
    Trust {
        key: Box<NewKey>,
        issued_at: Timestamp,
        prior: Option<Prior>,
    },
    Remove {
        key: KeyRef,
    },
}

/// Check a Key step on this Machine. A trust opens as a one-shot step of a bundle whose
/// window holds at `facts.now` and that names this Machine among its Members. A removal
/// opens alone or as a step, with no window. Whether the key was already removed here,
/// whether a trust edits a grant, and whether a removal leaves a key behind, are the
/// record's to say.
///
/// # Errors
/// Returns the opening's refusal, or a mismatch naming the Cluster, this Machine, or a
/// CI or agent key scope its kind may not hold.
pub fn verify(
    step: &Signed<KeyStep>,
    facts: &KeyFacts<'_>,
) -> Result<(KeyVerified, Approver), AuthorityRefusal> {
    let trust = matches!(step.open()?.change, KeyChange::Trust { .. });
    let (body, by, cluster) = if trust {
        open_one_shot(step, facts.trusted, facts.cluster, facts.now)?
    } else {
        open_approval(step, facts.trusted, facts.cluster)?
    };
    first_mismatch([
        (MismatchField::Cluster, body.cluster == cluster),
        (
            MismatchField::ThisMachine,
            match &body.change {
                KeyChange::Trust { members, .. } => members.contains(&facts.member),
                KeyChange::Remove { .. } => true,
            },
        ),
        (
            MismatchField::KeyScope,
            match &body.change {
                KeyChange::Trust { key, .. } => key.fits(),
                KeyChange::Remove { .. } => true,
            },
        ),
    ])?;
    let verified = match body.change {
        KeyChange::Trust { key, prior, .. } => {
            let bundle = step.proposal.as_deref().ok_or(AuthorityRefusal::Mismatch {
                field: MismatchField::Proposal,
            })?;
            let issued_at = bundle.open()?.issued_at;
            if let NewKey::Client {
                access, expires_at, ..
            } = *key
            {
                client_lifetime(access, issued_at, expires_at, facts.now)?;
            }
            KeyVerified::Trust {
                key,
                issued_at,
                prior,
            }
        }
        KeyChange::Remove { key } => KeyVerified::Remove { key },
    };
    Ok((verified, by))
}

/// Refuse a browser's or visitor's key that has expired at `now`, or that would outlive its
/// kind's lifetime past `issued_at` or past `now` on this Machine's clock, so a signer's clock
/// running ahead never stretches it.
fn client_lifetime(
    access: ClientAccess,
    issued_at: Timestamp,
    expires_at: Timestamp,
    now: Timestamp,
) -> Result<(), AuthorityRefusal> {
    let max = access.max_lifetime_millis();
    if expires_at <= issued_at
        || expires_at.as_millis() - issued_at.as_millis() > max
        || expires_at > now.plus(max)
    {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Lifetime,
        });
    }
    if now >= expires_at {
        return Err(AuthorityRefusal::Expired);
    }
    Ok(())
}

#[cfg(test)]
#[path = "key_tests.rs"]
mod tests;
