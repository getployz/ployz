//! join_consumption covers settlement at ENTRY. C retries the same signed
//! answer. The private anchor authenticates ENTRY, never C. A staged visit
//! carries C's grant and an independently verified withdrawal of D. The
//! restrictions reply can arrive in either order. Progress assumes working
//! validation, restored delivery and an eligible ENTRY after the last edit.

use super::{
    C, Checker, ENTRY, FRESH_ID, Member, Model, Narrated, Property, RemovedMember, Variant,
    WaypostPublicKey, harness, permits_grant,
};
use ployz_decide::member_removal::{Import, Standing, import, ready, standings};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Evidence {
    Complete,
    Partial,
    WrongEndpoint,
    WrongRecipient,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Reply {
    #[default]
    InFlight,
    Lost,
    Applied,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    grants: Vec<Member>,
    pending: Option<(Evidence, u64)>,
    reply: Reply,
    unavailable: bool,
    issuer_removed: bool,
    withdrawn: bool,
    restarted: bool,
    participating: bool,
    // Independent history of the first publication.
    learned: bool,
    unauthorized: bool,
    missed_withdrawal: bool,
}

impl State {
    fn revision(&self) -> u64 {
        u64::from(self.issuer_removed)
            + u64::from(self.withdrawn)
            + u64::from(self.learned)
            + u64::from(self.reply == Reply::Applied)
    }

    fn restrictions(&self) -> Vec<RemovedMember> {
        [(self.issuer_removed, ENTRY.id), (self.withdrawn, *FRESH_ID)]
            .into_iter()
            .filter_map(|(removed, id)| {
                removed.then_some(RemovedMember {
                    id,
                    public_key: None,
                })
            })
            .collect()
    }

    fn assigned(&self) -> bool {
        self.grants
            .iter()
            .zip(standings(&self.grants, &self.restrictions()))
            .any(|(member, standing)| member == &*C && standing == Standing::Active)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Stage(Evidence),
    Commit,
    RemoveIssuer,
    ToggleValidator,
    LoseReply,
    RetryConfirmation,
    ApplyRestrictions,
    Restart,
    Participate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    TrustIssuerId,
    IgnoreWithdrawal,
    FailOpen,
    AppendDuplicate,
    LoseHistory,
    SkipRestrictions,
    SkipAssignment,
    WaitForNextChange,
    CacheContactsAtEnrollment,
    AllowPartial,
    ReplayStale,
    DropWithdrawal,
    AcceptWrongRecipient,
}

#[derive(Clone, Copy, Debug, Default)]
struct Publication(Variant<Fault>);

const VALID: &str = "only current complete evidence publishes the exact assignment";
const DURABLE: &str = "one learned assignment survives issuer removal and restart";
const READY: &str = "participation requires restrictions and the assigned self";
const WITHDRAWAL: &str = "a partial set still applies an independent withdrawal";
const PROGRESS: &str = "a healed join can finish without another crash or duplicate delivery";

impl Publication {
    fn can_finish(&self, s: &State) -> bool {
        use Action::*;
        if s.issuer_removed || s.participating {
            return true;
        }
        let mut current = s.clone();
        if s.unavailable {
            current = self.next_state(s, ToggleValidator).unwrap();
        }
        for action in [
            RetryConfirmation,
            ApplyRestrictions,
            Commit,
            Stage(Evidence::Complete),
            Commit,
            Participate,
        ] {
            if current.learned && matches!(action, Commit | Stage(_)) {
                continue;
            }
            let mut offered = Vec::new();
            self.actions(&current, &mut offered);
            if offered.contains(&action) {
                let Some(next) = self.next_state(&current, action) else {
                    return false;
                };
                current = next;
            }
        }
        current.participating
    }
}

impl Model for Publication {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, s: &State, actions: &mut Vec<Action>) {
        use Action::*;
        use Evidence::*;
        use Fault::*;
        let fault = self.0.proposal();
        if s.pending.is_some() {
            actions.push(Commit);
        } else if fault != Some(CacheContactsAtEnrollment) {
            actions.extend([Complete, Partial, WrongEndpoint, WrongRecipient].map(Stage));
        }
        if !s.issuer_removed {
            actions.push(RemoveIssuer);
        }
        if !s.restarted {
            actions.push(Restart);
        }
        match s.reply {
            Reply::InFlight => actions.extend([LoseReply, ApplyRestrictions]),
            Reply::Lost if !s.issuer_removed => actions.push(RetryConfirmation),
            Reply::Lost | Reply::Applied => {}
        }
        if !(s.participating || (fault == Some(WaitForNextChange) && s.restarted))
            && ready(
                s.reply == Reply::Applied || fault == Some(SkipRestrictions),
                s.assigned() || fault == Some(SkipAssignment),
            )
        {
            actions.push(Participate);
        }
        actions.push(ToggleValidator);
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        use Action::*;
        use Evidence::*;
        use Fault::*;
        let fault = self.0.proposal();
        let mut s = last.clone();
        match action {
            Stage(evidence) => s.pending = Some((evidence, s.revision())),
            ToggleValidator => s.unavailable = !s.unavailable,
            RemoveIssuer => s.issuer_removed = true,
            Restart => {
                s.restarted = true;
                s.participating = false;
                s.pending = None;
                if fault == Some(LoseHistory) {
                    s.grants.clear();
                }
            }
            LoseReply => s.reply = Reply::Lost,
            RetryConfirmation => s.reply = Reply::InFlight,
            ApplyRestrictions => s.reply = Reply::Applied,
            Participate => s.participating = true,
            Commit => {
                let (evidence, staged) = s.pending.take()?;
                if s.unavailable && fault != Some(FailOpen) {
                    return None;
                }
                let mut issuer = ENTRY.clone();
                if evidence == WrongEndpoint && fault != Some(TrustIssuerId) {
                    issuer.waypost_key = WaypostPublicKey([9; 32]);
                }
                let mut candidate = C.clone();
                if evidence == WrongRecipient {
                    candidate.waypost_key = WaypostPublicKey([8; 32]);
                }
                let mut removed = s.restrictions();
                if fault == Some(IgnoreWithdrawal) {
                    removed.retain(|r| r.id != ENTRY.id);
                }
                let current = s.revision();
                let sender =
                    issuer == *ENTRY && (!s.issuer_removed || fault == Some(IgnoreWithdrawal));
                let decision = import(
                    staged,
                    if fault == Some(ReplayStale) {
                        staged
                    } else {
                        current
                    },
                    sender,
                    evidence != Partial || fault == Some(AllowPartial),
                );
                let eligible = !s.issuer_removed
                    && evidence != WrongEndpoint
                    && staged == current
                    && !s.unavailable;
                if decision != Import::Refuse && fault != Some(DropWithdrawal) {
                    s.unauthorized |= !eligible;
                    s.withdrawn = true;
                }
                s.missed_withdrawal |= eligible && evidence == Partial && !s.withdrawn;
                if decision == Import::Complete
                    && (candidate == *C || fault == Some(AcceptWrongRecipient))
                    && permits_grant(&issuer, &candidate, std::slice::from_ref(&ENTRY), &removed)
                    && (!s.grants.contains(&candidate)
                        || (fault == Some(AppendDuplicate) && s.grants.len() == 1))
                {
                    s.grants.push(candidate);
                    s.unauthorized |= !eligible || evidence != Complete;
                    s.learned = true;
                }
            }
        }
        Some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(READY, |_, s: &State| {
                !s.participating
                    || (s.reply == Reply::Applied && s.learned && s.grants.contains(&C))
            }),
            Property::always(PROGRESS, Self::can_finish),
            Property::always(VALID, |_, s: &State| !s.unauthorized),
            Property::always(WITHDRAWAL, |_, s: &State| !s.missed_withdrawal),
            Property::always(DURABLE, |_, s: &State| {
                s.grants.len() == usize::from(s.learned) && s.grants.iter().all(|m| m == &*C)
            }),
        ]
    }
}

impl Narrated for Publication {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .filter_map(|(_, action)| action.map(|a| format!("{a:?}")))
            .collect::<Vec<_>>()
            .join(" -> ")
    }
}

#[test]
fn settled_retry_repairs_publication_without_reissuing() {
    use Action::*;
    use Fault::*;
    let model = Publication::default();
    let checker = harness::check(model);
    println!(
        "publication: {} states, maximum depth {}",
        checker.unique_state_count(),
        checker.max_depth()
    );
    checker.assert_properties();
    let stage = Stage(Evidence::Complete);
    let path = harness::follow(
        model,
        &[
            stage,
            ToggleValidator,
            ToggleValidator,
            Commit,
            LoseReply,
            RetryConfirmation,
            ApplyRestrictions,
            Restart,
            stage,
            Commit,
            Participate,
            RemoveIssuer,
        ],
    );
    let end = harness::last(&path);
    assert!(end.participating && end.assigned());
    for (fault, property) in [
        (TrustIssuerId, VALID),
        (IgnoreWithdrawal, VALID),
        (FailOpen, VALID),
        (AppendDuplicate, DURABLE),
        (LoseHistory, DURABLE),
        (SkipRestrictions, READY),
        (SkipAssignment, READY),
        (WaitForNextChange, PROGRESS),
        (CacheContactsAtEnrollment, PROGRESS),
        (AllowPartial, VALID),
        (ReplayStale, VALID),
        (DropWithdrawal, WITHDRAWAL),
        (AcceptWrongRecipient, VALID),
    ] {
        harness::breaks(Publication(Variant::Proposed(fault)), property);
    }
}
