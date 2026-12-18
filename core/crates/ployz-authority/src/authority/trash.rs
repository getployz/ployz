//! A person's approval to restore or empty named entries of one Server's Trash.
//!
//! The approval names the Cluster, the one Machine whose Trash it reaches, what it does
//! and every entry it does it to, for a bounded lifetime. A Machine takes an Operator's
//! restore or empty only with an approval that names it and the very entries the request
//! names, so Cloud can carry it to no other Machine, entry or action. A Trash ID is never
//! minted twice, so an approval sent again within its window reaches nothing it didn't
//! already: a restored or emptied entry is gone, and a restore already pinned replays.
//!
//! A [`TrashIntoApproval`] makes one entry the data of a new Volume instead. It names the
//! Volume and the birth it carries, so only a version that expects that birth mounts it,
//! and since that Volume may then serve any Server of its Environment, only a key that may
//! sign lasting authority signs it: a passkey's own prompt or a full CLI Device, never a
//! dashboard session.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    canonical::Timestamp,
    keys::{Approver, Purpose, Signed, SignerKey, Statement},
    open::{in_namespace, the_signer},
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::Ask,
    trusted_key::TrustedKeys,
    validity::{self, MAX_LIFETIME_MILLIS},
};
use crate::{
    DockerVolumeName, MachineId, Namespace, Replace, SealingPublicKey, TrashId, VolumeBirth,
};

/// What an approval lets the Machine do to its entries.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TrashAction {
    /// Put each entry's data back, as `ployz volume trash restore` does.
    Restore,
    /// Put each entry's data back in place of the copy of the same data its Server holds
    /// when that copy holds nothing of its own; the copy goes to the Trash, as
    /// `ployz volume trash restore --replace` does.
    Replace,
    /// [`Self::Replace`] of a copy that holds data of its own too, as
    /// `ployz volume trash restore --replace --even-with-data` does.
    ReplaceAny,
    /// Destroy each entry for good.
    Empty,
}

impl TrashAction {
    #[must_use]
    pub const fn of(replace: Option<Replace>) -> Self {
        match replace {
            None => Self::Restore,
            Some(Replace::Empty) => Self::Replace,
            Some(Replace::Any) => Self::ReplaceAny,
        }
    }

    #[must_use]
    pub const fn replace(self) -> Option<Replace> {
        match self {
            Self::Replace => Some(Replace::Empty),
            Self::ReplaceAny => Some(Replace::Any),
            Self::Restore | Self::Empty => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct TrashApproval {
    /// The Cluster's Sealing public key, which every Machine holds and Cloud cannot mint.
    pub cluster: SealingPublicKey,
    /// The one Machine whose Trash this reaches.
    pub machine: MachineId,
    pub action: TrashAction,
    /// Every entry it reaches, sorted, each once.
    pub ids: Vec<TrashId>,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    /// A Device, or `"passkey"` for a passkey's own prompt.
    pub signer: SignerKey,
}

impl Statement for TrashApproval {
    const PURPOSE: Purpose = Purpose::Workflow;
    const TAKES_ASSERTION: bool = true;
    fn signed_at(&self) -> Option<Timestamp> {
        Some(self.issued_at)
    }
}

/// What a client knows when it drafts an approval.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct TrashTerms {
    pub cluster: SealingPublicKey,
    pub machine: MachineId,
    pub action: TrashAction,
    pub ids: Vec<TrashId>,
    pub issued_at: Timestamp,
    pub signer: SignerKey,
}

impl TrashApproval {
    /// The approval of `terms`, its entries sorted and each once, for the longest lifetime
    /// a Machine takes.
    #[must_use]
    pub fn drafted(terms: &TrashTerms) -> Self {
        let mut ids = terms.ids.clone();
        ids.sort_unstable();
        ids.dedup();
        Self {
            cluster: terms.cluster,
            machine: terms.machine,
            action: terms.action,
            ids,
            issued_at: terms.issued_at,
            expires_at: terms.issued_at.plus(MAX_LIFETIME_MILLIS),
            signer: terms.signer,
        }
    }
}

/// What a Machine knows when it checks a Trash approval.
#[derive(Clone, Copy, Debug)]
pub struct TrashFacts<'a> {
    pub trusted: &'a TrustedKeys,
    /// The Sealing public key this Machine holds, or `None` while it holds none.
    pub cluster: Option<SealingPublicKey>,
    pub machine: MachineId,
    pub now: Timestamp,
}

/// What an Operator's Trash request asks of an approval.
#[derive(Clone, Copy, Debug)]
pub enum TrashAsk<'a> {
    /// One entry restored, in either of its calls.
    Restore {
        id: TrashId,
        replace: Option<Replace>,
    },
    /// Exactly these entries emptied, never the whole Trash.
    Empty { ids: &'a [TrashId], bulk: bool },
}

/// Check `approval` lets this Machine do what `ask` asks now: signed by a Device this
/// Machine trusts or answered by a trusted passkey's own prompt, alone and not in a
/// bundle, naming this Cluster and this Machine, the action asked, and the entries asked.
/// A restore names one of its entries, since each restore is its own request; an empty
/// names exactly its entries, in any order, and never asks for the whole Trash.
///
/// # Errors
/// Returns the first [`AuthorityRefusal`] found: an unsigned or badly signed approval, a
/// malformed body, an approver that isn't the signer the body names or whose kind doesn't
/// cover the Trash, a body that rides a bundle or names another Cluster, Machine, action
/// or set of entries, an invalid lifetime, or an expired window.
pub fn verify(
    approval: &Signed<TrashApproval>,
    ask: TrashAsk<'_>,
    facts: &TrashFacts<'_>,
) -> Result<Approver, AuthorityRefusal> {
    let approvers = approval.approvers(facts.trusted)?;
    if approval.proposal.is_some() {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    }
    let body = approval.open()?;
    let by = the_signer(approvers, body.signer)?;
    facts.trusted.covers(&by, Ask::Trash)?;
    let cluster = facts.cluster.ok_or(AuthorityRefusal::NoClusterIdentity)?;
    let (action, entries) = match ask {
        TrashAsk::Restore { id, replace } => (TrashAction::of(replace), body.ids.contains(&id)),
        TrashAsk::Empty { ids, bulk } => {
            let mut asked = ids.to_vec();
            asked.sort_unstable();
            asked.dedup();
            (
                TrashAction::Empty,
                !bulk && asked.len() == ids.len() && asked == body.ids,
            )
        }
    };
    first_mismatch([
        (MismatchField::Cluster, body.cluster == cluster),
        (MismatchField::ThisMachine, body.machine == facts.machine),
        (MismatchField::TrashAction, body.action == action),
        (MismatchField::TrashEntries, entries),
    ])?;
    validity::verify(body.issued_at, body.expires_at, facts.now)?;
    Ok(by)
}

/// A person's approval to make Trash entry `id` on one Machine the data of the new Volume
/// `into`, born as `birth` in `namespace`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct TrashIntoApproval {
    /// The Cluster's Sealing public key, which every Machine holds and Cloud cannot mint.
    pub cluster: SealingPublicKey,
    /// The one Machine whose Trash holds the entry.
    pub machine: MachineId,
    pub id: TrashId,
    /// The Environment the new Volume is in; `into` and `birth` both name it.
    pub namespace: Namespace,
    /// The new Volume's physical name.
    pub into: DockerVolumeName,
    pub birth: VolumeBirth,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    /// A Device, or `"passkey"` for a passkey's own prompt.
    pub signer: SignerKey,
}

impl Statement for TrashIntoApproval {
    const PURPOSE: Purpose = Purpose::Workflow;
    const TAKES_ASSERTION: bool = true;
    fn signed_at(&self) -> Option<Timestamp> {
        Some(self.issued_at)
    }
}

/// What a client knows when it drafts a restore into a new Volume.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct TrashIntoTerms {
    pub cluster: SealingPublicKey,
    pub machine: MachineId,
    pub id: TrashId,
    pub namespace: Namespace,
    pub into: DockerVolumeName,
    pub birth: VolumeBirth,
    pub issued_at: Timestamp,
    pub signer: SignerKey,
}

impl TrashIntoApproval {
    /// The approval of `terms`, for the longest lifetime a Machine takes.
    #[must_use]
    pub fn drafted(terms: &TrashIntoTerms) -> Self {
        Self {
            cluster: terms.cluster,
            machine: terms.machine,
            id: terms.id,
            namespace: terms.namespace.clone(),
            into: terms.into.clone(),
            birth: terms.birth.clone(),
            issued_at: terms.issued_at,
            expires_at: terms.issued_at.plus(MAX_LIFETIME_MILLIS),
            signer: terms.signer,
        }
    }
}

/// What an Operator's restore into a new Volume asks of an approval.
#[derive(Clone, Copy, Debug)]
pub struct TrashIntoAsk<'a> {
    pub id: TrashId,
    pub into: &'a DockerVolumeName,
    pub birth: &'a VolumeBirth,
}

/// Check `approval` lets this Machine make entry `ask.id` the data of `ask.into`, born as
/// `ask.birth`, now: signed alone, not in a bundle, by a Device this Machine trusts or a
/// trusted passkey's own prompt, whose kind may sign lasting authority, naming this Cluster
/// and this Machine, and a Volume and birth both in the Namespace it names.
///
/// # Errors
/// Returns the first [`AuthorityRefusal`] found: an unsigned or badly signed approval, a
/// malformed body, an approver that isn't the signer the body names or may not sign a
/// restore (a dashboard session, a CI or agent key), a body that rides a bundle or names
/// another Cluster, Machine, entry, Namespace, Volume or birth, a birth not restored onto
/// this Machine, an invalid lifetime, or an expired window.
pub fn verify_into(
    approval: &Signed<TrashIntoApproval>,
    ask: TrashIntoAsk<'_>,
    facts: &TrashFacts<'_>,
) -> Result<Approver, AuthorityRefusal> {
    let approvers = approval.approvers(facts.trusted)?;
    if approval.proposal.is_some() {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    }
    let body = approval.open()?;
    let by = the_signer(approvers, body.signer)?;
    facts.trusted.covers(&by, Ask::TrashInto)?;
    let cluster = facts.cluster.ok_or(AuthorityRefusal::NoClusterIdentity)?;
    first_mismatch([
        (MismatchField::Cluster, body.cluster == cluster),
        (MismatchField::ThisMachine, body.machine == facts.machine),
        (MismatchField::TrashEntries, body.id == ask.id),
        (
            MismatchField::Namespace,
            in_namespace(&body.namespace, &body.into) && body.birth.namespace == body.namespace,
        ),
        (
            MismatchField::CopyDestination,
            body.into == *ask.into
                && body.birth == *ask.birth
                && body.birth.restores_onto(body.machine),
        ),
    ])?;
    validity::verify(body.issued_at, body.expires_at, facts.now)?;
    Ok(by)
}

/// Open `approval` as the Store does before it records the new Volume's birth, with no key
/// to check a signature against: one that rides a bundle or carries neither a signature nor
/// a passkey's answer is refused, so a restore no Server would take never claims a Volume.
///
/// # Errors
/// Returns [`AuthorityRefusal::Mismatch`] naming the proposal for one in a bundle or the new
/// Volume for a birth not restored onto the approval's Machine,
/// [`AuthorityRefusal::Unsigned`] for an unsigned one, and a malformed body's refusal.
pub fn open_into(
    approval: &Signed<TrashIntoApproval>,
) -> Result<TrashIntoApproval, AuthorityRefusal> {
    if approval.proposal.is_some() {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal,
        });
    }
    if approval.signatures.is_empty() && approval.assertions.is_empty() {
        return Err(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow,
        });
    }
    let body = approval.open()?;
    if !body.birth.restores_onto(body.machine) {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::CopyDestination,
        });
    }
    Ok(body)
}

#[cfg(test)]
#[path = "trash_tests.rs"]
mod tests;
