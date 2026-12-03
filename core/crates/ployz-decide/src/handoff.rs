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
    StartPending {
        label: Option<&'a DeploymentLogId>,
    },
    StartRouted,
    Hold {
        run: &'a DeploymentLogId,
    },
    Route {
        label: Option<&'a DeploymentLogId>,
    },
    Stop {
        by: &'a StopBy,
    },
}

impl<'a> RunEffect<'a> {
    #[must_use]
    pub fn start(label: Option<&'a DeploymentLogId>, rotation: &CopyRotation) -> Self {
        match rotation {
            CopyRotation::Pending => Self::StartPending { label },
            CopyRotation::In | CopyRotation::Held(_) | CopyRotation::Out => Self::StartRouted,
        }
    }

    #[must_use]
    pub fn fenced_run(self) -> Option<&'a DeploymentLogId> {
        match self {
            Self::Create { deployment } => deployment,
            Self::StartPending { label } => label,
            Self::StartRouted | Self::Stop { by: StopBy::Person } => None,
            Self::Hold { run }
            | Self::Stop {
                by: StopBy::Run(run),
            } => Some(run),
            Self::Route { label } => label,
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
