//! A stop-first hand-off on its old copy's owner, and the Restore that puts that copy back.
//!
//! A run that holds an In copy for a stop-first replacement marks the copy with its new
//! copy's slot, in the write of Held. The mark ends with the copy's next In or Out write,
//! its removal, a person's stop, or the end of a Restore. A Restore refuses the run's later
//! effects on the Service for good, then takes the copy back one [`next`] step at a time,
//! each under the Service's claim. The daemon and `ployz-verify` call the same decisions.

use ployz_core::{ContainerRefusal, ContainerRefusalReason, CopyRotation, DeploymentLogId};

/// An effect a want asks of one copy of a Service on its owner.
#[derive(Clone, Copy, Debug)]
pub enum RunEffect<'a> {
    /// A create of a copy for `deployment`, the run the copy is labelled with.
    Create {
        deployment: Option<&'a DeploymentLogId>,
    },
    /// A start of a copy labelled with `label`, at `rotation`.
    Start {
        label: Option<&'a DeploymentLogId>,
        rotation: &'a CopyRotation,
    },
    /// A write of Held for `run`.
    Hold { run: &'a DeploymentLogId },
    /// A write of In on a copy labelled with `label`.
    Route { label: Option<&'a DeploymentLogId> },
    /// A stop sent for `run`, or by a person when `None`.
    Stop { run: Option<&'a DeploymentLogId> },
}

impl<'a> RunEffect<'a> {
    /// The run whose refusal refuses this effect. A start of a copy that was ever routed
    /// and an In write of another run's copy act for no run: a person may still start and
    /// route a copy a refused run once held.
    #[must_use]
    pub fn fenced_run(self) -> Option<&'a DeploymentLogId> {
        match self {
            Self::Create { deployment } => deployment,
            Self::Start { label, rotation } => (*rotation == CopyRotation::Pending)
                .then_some(label)
                .flatten(),
            Self::Hold { run } => Some(run),
            Self::Route { label } => label,
            Self::Stop { run } => run,
        }
    }
}

/// The owner's answer to an effect of `run` once a Restore refused that run.
#[must_use]
pub fn refusal(run: &DeploymentLogId) -> ContainerRefusal {
    ContainerRefusal {
        reason: ContainerRefusalReason::RunRestored,
        message: format!(
            "a Restore refused Deploy run {run} for this Service on this Server; deploy again"
        ),
        capability: None,
    }
}

/// Whether a rotation write to `to` ends the copy's hand-off.
#[must_use]
pub fn ends_handoff(to: &CopyRotation) -> bool {
    matches!(to, CopyRotation::In | CopyRotation::Out)
}

/// One copy as a Restore reads it on the owner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Seen {
    pub rotation: CopyRotation,
    pub running: bool,
}

/// The copy in the replacement's slot, and whether the restored run made it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InSlot<Id> {
    pub id: Id,
    pub rotation: CopyRotation,
    pub made_by_run: bool,
}

/// What a Restore does next for one handed-off copy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Next<Id> {
    /// The old copy is In.
    Restored,
    /// A person's stop, an Out or a removal ended the hand-off: the copy stays as it is.
    Released,
    /// The replacement is In, the run's hand-off done, so it stays and the old copy stays
    /// as it is.
    KeepReplacement(Id),
    /// Take the replacement out of routing, so it can go.
    TakeOutReplacement(Id),
    /// Remove the replacement, draining it first when it was routed.
    RemoveReplacement {
        replacement: Id,
        routed: bool,
    },
    StartOld,
    /// Wait for the running old copy's health, then route it.
    BringOldIn,
    /// The old copy is gone while still marked.
    OldGone,
    /// A copy another run made holds the replacement's slot.
    SlotTaken(Id),
}

/// The next step of the Restore of `run`'s hand-off of `old`, from whether the copy is
/// still `marked` for that run and what holds the replacement's slot.
#[must_use]
pub fn next<Id: Clone>(
    run: &DeploymentLogId,
    marked: bool,
    old: Option<&Seen>,
    slot: Option<&InSlot<Id>>,
) -> Next<Id> {
    let Some(old) = old else {
        return if marked {
            Next::OldGone
        } else {
            Next::Released
        };
    };
    if old.rotation == CopyRotation::In {
        return Next::Restored;
    }
    if !marked || old.rotation != CopyRotation::Held(run.clone()) {
        return Next::Released;
    }
    let Some(slot) = slot else {
        return if old.running {
            Next::BringOldIn
        } else {
            Next::StartOld
        };
    };
    let replacement = slot.id.clone();
    if !slot.made_by_run {
        return Next::SlotTaken(replacement);
    }
    match slot.rotation {
        CopyRotation::In => Next::KeepReplacement(replacement),
        CopyRotation::Held(_) => Next::TakeOutReplacement(replacement),
        CopyRotation::Pending => Next::RemoveReplacement {
            replacement,
            routed: false,
        },
        CopyRotation::Out => Next::RemoveReplacement {
            replacement,
            routed: true,
        },
    }
}
