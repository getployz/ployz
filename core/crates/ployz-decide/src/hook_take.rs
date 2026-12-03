//! The hand-over of a Service's last pre-deploy hook to the Deploy run that starts the
//! next one. A run removes the older hooks before it starts its own, and a hook never
//! starts again, so while the hook a plan saw is still on its Machine no other run has
//! started a hook since. The run asks that Machine to take the hook for it right before
//! its own hook starts. The Machine records which run took it, then removes it, under the
//! Service's claim, so of two runs that planned from the same hook only one gets it, and
//! the one that did gets it again when it resends.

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

/// What the Machine holding `hook` does when `run` asks to take it. `present` is whether
/// the Machine still has the hook, and `recorded` the last take it recorded for the
/// hook's Service.
///
/// A recorded take of a hook still present is one whose removal never finished, so its
/// run was never answered and another run may take the hook over.
#[must_use]
pub fn decide(
    hook: &ContainerId,
    run: &DeploymentLogId,
    present: bool,
    recorded: Option<&Recorded>,
) -> Take {
    let own = recorded.is_some_and(|recorded| recorded.hook == *hook && recorded.run == *run);
    match (own, present) {
        (true, true) => Take::Finish,
        (true, false) => Take::Answer(HookTaken::Taken),
        (false, true) => Take::Record,
        (false, false) => Take::Answer(HookTaken::Superseded {
            by: recorded
                .filter(|recorded| recorded.hook == *hook)
                .map(|recorded| recorded.run.clone()),
        }),
    }
}

/// How a run clears the older hooks before it starts its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Clear {
    /// Ask the hook's Machine to take it.
    Take,
    /// Remove each older hook, as before the take existed: one already gone counts as
    /// removed.
    Remove,
}

/// How a run clears the hooks its plan saw. `last_at_rest` is whether the plan saw exactly
/// one hook and that hook had ended, and `claim` is what its Machine's row says of the
/// take.
#[must_use]
pub fn clear(last_at_rest: bool, claim: Claim) -> Clear {
    if last_at_rest && claim.may_ask() {
        Clear::Take
    } else {
        Clear::Remove
    }
}

/// What a run does when the hook's Machine doesn't know the take. A Machine whose row
/// claimed nothing is an older one, so the run removes the hook as before; one whose row
/// advertised the take went back to an older release since the plan, and the run can't
/// tell whether another run took the hook, so its own hook doesn't start.
#[must_use]
pub fn unsupported(claim: Claim) -> Unsupported {
    match claim {
        Claim::Unclaimed | Claim::Lacks => Unsupported::Remove,
        Claim::Advertises => Unsupported::Refuse,
    }
}

/// See [`unsupported`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unsupported {
    Remove,
    Refuse,
}
