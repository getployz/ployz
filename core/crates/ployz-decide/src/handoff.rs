use ployz_core::{ContainerRefusal, ContainerRefusalReason, CopyRotation, DeploymentLogId};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StopBy {
    Run(DeploymentLogId),
    Person,
}

#[derive(Clone, Copy, Debug)]
pub enum RunEffect<'a> {
    Create {
        deployment: Option<&'a DeploymentLogId>,
    },
    Hold {
        run: &'a DeploymentLogId,
    },
    Stop {
        by: &'a StopBy,
    },
    BringUpForRun {
        run: &'a DeploymentLogId,
    },
    PublishPending {
        created_by: Option<&'a DeploymentLogId>,
    },
    BringUpUnclaimed,
}

impl<'a> RunEffect<'a> {
    #[must_use]
    pub fn bring_up(
        acting: Option<&'a DeploymentLogId>,
        created_by: Option<&'a DeploymentLogId>,
        rotation: &CopyRotation,
    ) -> Self {
        match (acting, rotation) {
            (Some(run), _) => Self::BringUpForRun { run },
            (None, CopyRotation::Pending) => Self::PublishPending { created_by },
            (None, CopyRotation::In | CopyRotation::Held(_) | CopyRotation::Out) => {
                Self::BringUpUnclaimed
            }
        }
    }

    #[must_use]
    pub fn fenced_run(self) -> Option<&'a DeploymentLogId> {
        match self {
            Self::Create { deployment } => deployment,
            Self::Hold { run }
            | Self::BringUpForRun { run }
            | Self::Stop {
                by: StopBy::Run(run),
            } => Some(run),
            Self::PublishPending { created_by } => created_by,
            Self::BringUpUnclaimed | Self::Stop { by: StopBy::Person } => None,
        }
    }
}

#[must_use]
pub fn refusal(run: &DeploymentLogId) -> ContainerRefusal {
    ContainerRefusal {
        reason: ContainerRefusalReason::RunRestored,
        message: format!(
            "a Restore refused Deploy run {run} for this Service on this Server; deploy again"
        ),
        capability: None,
        last_in: None,
    }
}

#[must_use]
pub fn restoring(run: &DeploymentLogId) -> ContainerRefusal {
    ContainerRefusal {
        reason: ContainerRefusalReason::RunRestored,
        message: format!(
            "a Restore of Deploy run {run} is bringing this Container back; try again once it ends"
        ),
        capability: None,
        last_in: None,
    }
}

#[must_use]
pub fn ends_handoff(to: &CopyRotation) -> bool {
    matches!(to, CopyRotation::In | CopyRotation::Out)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OldCopy {
    pub rotation: CopyRotation,
    pub running: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InSlot<Id> {
    pub id: Id,
    pub rotation: CopyRotation,
    pub made_by_run: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Next<Id> {
    Restored,
    Released,
    KeepReplacement(Id),
    TakeOutReplacement(Id),
    RemoveReplacement { replacement: Id, routed: bool },
    StartOld,
    BringOldIn,
    OldGone,
    SlotTaken(Id),
}

#[must_use]
pub fn next<Id: Clone>(
    run: &DeploymentLogId,
    marked: bool,
    old: Option<&OldCopy>,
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
    match &slot.rotation {
        CopyRotation::Held(held) if held == run => Next::TakeOutReplacement(replacement),
        CopyRotation::In | CopyRotation::Held(_) => Next::KeepReplacement(replacement),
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
