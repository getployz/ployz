use ployz_core::{Claim, ContainerId, DeploymentLogId, HookTaken};

/// The take a Machine recorded for one Service: the hook and the run it went to.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Recorded {
    pub hook: ContainerId,
    pub run: DeploymentLogId,
}

/// What the hook's Machine does with a take.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Take {
    /// Change nothing and answer.
    Answer(HookTaken),
    /// Record the take for the asking run, then remove the hook, then answer
    /// [`HookTaken::Taken`].
    Record,
    /// The asking run's own take, recorded before a removal that did not finish: remove
    /// the hook, then answer [`HookTaken::Taken`].
    Finish,
}

enum Standing<'a> {
    Untaken,
    OwnUnfinished,
    Own,
    OtherUnfinished,
    Gone { by: Option<&'a DeploymentLogId> },
}

/// What the Machine holding `hook` does when `run` asks to take it. `present` is whether
/// the Machine still has the hook, and `recorded` the last take it recorded for the
/// hook's Service.
#[must_use]
pub fn decide(
    hook: &ContainerId,
    run: &DeploymentLogId,
    present: bool,
    recorded: Option<&Recorded>,
) -> Take {
    let taker = recorded
        .filter(|recorded| recorded.hook == *hook)
        .map(|recorded| &recorded.run);
    let standing = match (taker, present) {
        (Some(taker), true) if taker == run => Standing::OwnUnfinished,
        (Some(taker), false) if taker == run => Standing::Own,
        (Some(_), true) => Standing::OtherUnfinished,
        (None, true) => Standing::Untaken,
        (by, false) => Standing::Gone { by },
    };
    match standing {
        Standing::Untaken | Standing::OtherUnfinished => Take::Record,
        Standing::OwnUnfinished => Take::Finish,
        Standing::Own => Take::Answer(HookTaken::Taken),
        Standing::Gone { by } => Take::Answer(HookTaken::Superseded { by: by.cloned() }),
    }
}

/// What the row of the Machine holding the last hook says of the take, when a run may ask.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Row {
    Advertises,
    Unclaimed,
}

/// How a run clears the older hooks before it starts its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Clear<H> {
    /// Ask the Machine holding `hook` to take it.
    Take { hook: H, row: Row },
    /// Remove each older hook: one already gone counts as removed.
    Remove,
}

/// How a run clears the hooks its plan saw. `last` is the hook, with what its Machine's row
/// claims of the take, when the plan saw exactly one hook and saw it ended.
#[must_use]
pub fn clear<H>(last: Option<(H, Claim)>) -> Clear<H> {
    match last {
        Some((hook, Claim::Advertises)) => Clear::Take {
            hook,
            row: Row::Advertises,
        },
        Some((hook, Claim::Unclaimed)) => Clear::Take {
            hook,
            row: Row::Unclaimed,
        },
        Some((_, Claim::Lacks)) | None => Clear::Remove,
    }
}

#[must_use]
pub fn unsupported(row: Row) -> Unsupported {
    match row {
        Row::Unclaimed => Unsupported::Remove,
        Row::Advertises => Unsupported::Refuse,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unsupported {
    Remove,
    Refuse,
}
