//! A and B settle overlapping approvals in separate partitions. X visits A
//! over a pinned control address even after A withdraws the ordinary route.
//! Y is symmetric. X can also consult B after a warning from A. Authenticated
//! bindings, atomic directory commits and signature checks are inputs. A sent
//! reply cannot be recalled. Stable contact means one fresh exchange succeeds,
//! not that every schedule delivers it. See Embedded::refresh, Request::scope,
//! LocalMachine::receive_facts and LocalMachineRecord::apply_directory.

use ployz_decide::member_removal::{
    Import, Standing, Visit, import, releases_warning, rivals, standings, visit,
};

use super::{
    C as X, Checker, ENTRY as A, FRESH_ID, LazyLock, MachineId, Member, Model, Narrated, Property,
    RemovedMember, Site, Variant, WaypostPublicKey, WireGuardPublicKey, harness, merge,
    permits_grant, removes_member,
};

static B: LazyLock<Member> = LazyLock::new(|| Member {
    id: MachineId::parse("b".repeat(32)).unwrap(),
    public_key: WireGuardPublicKey([7; 32]),
    waypost_key: WaypostPublicKey([8; 32]),
    subnet: "10.210.3.0/24".parse().unwrap(),
});
static Y: LazyLock<Member> = LazyLock::new(|| Member {
    id: *FRESH_ID,
    public_key: WireGuardPublicKey([3; 32]),
    waypost_key: WaypostPublicKey([4; 32]),
    subnet: X.subnet,
});

fn forget(site: &mut Site, member: &Member) {
    merge(
        &mut site.removed,
        &mut site.pins,
        &[RemovedMember {
            id: member.id,
            public_key: None,
        }],
    );
}

fn denied(site: &Site, member: &Member) -> bool {
    removes_member(&site.removed, member.id, Some(member.public_key))
}

fn disputed(site: &Site) -> bool {
    site.pins.contains(&X) && site.pins.contains(&Y)
}

fn standing(site: &Site, member: &Member) -> Standing {
    site.pins
        .iter()
        .zip(standings(&site.pins, &site.removed))
        .find_map(|(pin, standing)| (pin == member).then_some(standing))
        .unwrap_or(Standing::Removed)
}

fn active(site: &Site, member: &Member) -> bool {
    standing(site, member) == Standing::Active
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Reply {
    Warning,
    Refusal,
    SignedY,
    InvalidSignature,
    Unconfirmed,
    Unrelated,
    Conflicting,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Pull {
    #[default]
    Armed,
    Idle,
    Requested,
    Staged {
        reply: Reply,
        complete: bool,
        stale: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Evidence {
    #[default]
    Unknown,
    Grant,
    Warning,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    a: Site,
    b: Site,
    x: Site,
    pull: Pull,
    // Facts survive a restart. A warning names Y but never pins it.
    evidence: Evidence,
    accepted: bool,
    unauthorized: bool,
    leaked_inventory: bool,
}

impl State {
    fn isolated(&self) -> bool {
        disputed(&self.x) || (self.evidence == Evidence::Warning && !denied(&self.x, &Y))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    LearnYAtA,
    LearnXAtB,
    LearnYAtX,
    ForgetY,
    ForgetX,
    ForgetYAtB,
    ConsultB,
    RemoveIssuer,
    Request,
    Lose,
    Incomplete,
    Receive,
    Inject(Reply),
    AdvanceRevision,
    MembershipTurn,
    RestartX,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    NoNotice,
    IgnoreRefusal,
    IgnoreWarningIssuer,
    RevealInventory,
    PinRival,
    LoseWarning,
    ParkRetry,
    MissConflict,
    ServeForgotten,
    TrustInvalid,
    TrustUnconfirmed,
    TrustPartial,
    TrustUnrelated,
    SelectRivalOnly,
    StaleIssuer,
    StaleRevision,
    ActiveHoldersOnly,
    DropActiveWhenQuarantined,
    OmitWarnedHolder,
    ActivateOnReceipt,
}

#[derive(Clone, Copy, Debug, Default)]
struct Conflict(Variant<Fault>);

const NOTICE: &str = "after both entries withdraw, X can isolate through A without a rival grant";
const REVOKED: &str = "a former member can still learn only its own removal from a current source";
const PRIVATE: &str = "a disputed caller receives no ordinary inventory";
const PROGRESS: &str = "a responsive trusted holder can repair X";
const AUTHORITY: &str = "only a trusted holder can serve a signed denial to an admitted peer";
const VOLUMES: &str = "both disputed grants remain possible volume holders";
const QUARANTINE: &str = "X counts every undenied holder even with only a warning";
const LINKS: &str = "disputed peers and an excluded local machine have no normal links";

impl Conflict {
    fn holders(&self, site: &Site, isolated: bool, warned: bool) -> Vec<MachineId> {
        let mut ids: Vec<_> = site
            .pins
            .iter()
            .filter(|pin| match self.0.proposal() {
                Some(Fault::ActiveHoldersOnly) => active(site, pin),
                Some(Fault::DropActiveWhenQuarantined) if isolated => !active(site, pin),
                _ => true,
            })
            .map(|pin| pin.id)
            .collect();
        if warned && !denied(site, &Y) && self.0.proposal() != Some(Fault::OmitWarnedHolder) {
            ids.push(Y.id);
        }
        ids
    }

    fn links(&self, s: &State, local: &Member, site: &Site) -> Vec<Member> {
        if local == &*X {
            if self.0.proposal() == Some(Fault::ActivateOnReceipt)
                && matches!(
                    s.pull,
                    Pull::Staged {
                        reply: Reply::SignedY,
                        ..
                    }
                )
            {
                return vec![B.clone()];
            }
            if s.evidence == Evidence::Warning && !denied(site, &Y) {
                return Vec::new();
            }
        }
        site.pins
            .iter()
            .filter(|peer| *peer != local && active(site, local) && active(site, peer))
            .cloned()
            .collect()
    }

    fn scope(&self, s: &State) -> Option<Visit> {
        let mut caller = standing(&s.a, &X);
        if caller == Standing::Removed && self.0.proposal() == Some(Fault::ServeForgotten) {
            caller = Standing::Active;
        }
        let target = s.isolated().then_some(Y.id);
        match visit(active(&s.a, &A), caller, target) {
            Some(Visit::Conflict) if self.0.proposal() == Some(Fault::NoNotice) => None,
            Some(Visit::Conflict) if self.0.proposal() == Some(Fault::RevealInventory) => {
                Some(Visit::Inventory)
            }
            scope => scope,
        }
    }

    // Drain a delayed response, then try one uninterrupted refresh. No restart,
    // new announcement or grant delivery may be needed to make progress.
    fn refresh(&self, s: &State) -> State {
        use Action::*;
        let mut current = s.clone();
        for action in [MembershipTurn, Request, Receive, MembershipTurn] {
            let mut offered = Vec::new();
            self.actions(&current, &mut offered);
            if offered.contains(&action) {
                current = self.next_state(&current, action).unwrap();
            }
        }
        current
    }

    fn can_warn(&self, s: &State) -> bool {
        if !disputed(&s.a) || !disputed(&s.b) || !active(&s.x, &A) || s.evidence == Evidence::Grant
        {
            return true;
        }
        let refreshed = self.refresh(s);
        let restarted = self.next_state(&refreshed, Action::RestartX).unwrap();
        [&refreshed, &restarted].into_iter().all(|state| {
            state.evidence == Evidence::Warning
                && !state.x.pins.contains(&Y)
                && !state.leaked_inventory
                && self.links(state, &X, &state.x).is_empty()
        })
    }

    fn can_withdraw(&self, s: &State) -> bool {
        if !denied(&s.a, &X) || denied(&s.x, &X) || !active(&s.x, &A) {
            return true;
        }
        let current = self.refresh(s);
        denied(&current.x, &X) && self.links(&current, &X, &current.x).is_empty()
    }

    fn can_repair(&self, s: &State) -> bool {
        if !s.isolated() || !active(&s.x, &A) || !denied(&s.a, &Y) || denied(&s.a, &X) {
            return true;
        }
        let current = self.refresh(s);
        let links = self.links(&current, &X, &current.x);
        current.accepted && links.contains(&A) && !links.contains(&Y)
    }
}

impl Model for Conflict {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let mut s = State::default();
        for (site, issuer, member) in [(&mut s.a, &*A, &*X), (&mut s.b, &*B, &*Y)] {
            site.pins = vec![A.clone(), B.clone()];
            assert!(permits_grant(issuer, member, &site.pins, &site.removed));
            site.pins.push(member.clone());
            assert!(active(site, member));
        }
        s.x = s.a.clone();
        vec![s]
    }

    fn actions(&self, s: &State, actions: &mut Vec<Action>) {
        use Action::*;
        if !s.a.pins.contains(&Y) && !denied(&s.a, &Y) {
            actions.push(LearnYAtA);
        }
        if !s.b.pins.contains(&X) {
            actions.push(LearnXAtB);
        }
        // Separate schedule with an independently delivered grant before healing.
        if s.evidence == Evidence::Unknown
            && !s.a.pins.contains(&Y)
            && !denied(&s.a, &Y)
            && s.pull == Pull::Armed
        {
            actions.push(LearnYAtX);
        }
        if s.a.pins.contains(&Y) {
            actions.push(ForgetY);
        }
        if s.a.pins.contains(&X) {
            actions.push(ForgetX);
        }
        if disputed(&s.b) {
            actions.push(ForgetYAtB);
        }
        if s.x.pins.contains(&A) {
            actions.push(RemoveIssuer);
        }
        actions.push(RestartX);
        match s.pull {
            Pull::Idle => {}
            Pull::Armed => {
                if s.evidence == Evidence::Warning
                    && s.isolated()
                    && !denied(&s.x, &X)
                    && active(&s.x, &B)
                    && denied(&s.b, &Y)
                    && visit(active(&s.b, &B), standing(&s.b, &X), Some(Y.id))
                        == Some(Visit::Resolution(Y.id))
                {
                    actions.push(ConsultB);
                }
                if active(&s.x, &A) && !denied(&s.x, &X) {
                    actions.push(Request);
                }
            }
            Pull::Requested => {
                actions.push(Lose);
                match self.scope(s) {
                    Some(Visit::Conflict) if !s.isolated() && rivals(&X, &Y) && disputed(&s.a) => {
                        actions.extend([Receive, Incomplete])
                    }
                    Some(Visit::Resolution(id)) if id == Y.id && denied(&s.a, &Y) => {
                        actions.extend([Receive, Incomplete])
                    }
                    Some(Visit::Inventory | Visit::Refusal) => actions.push(Receive),
                    _ => {}
                }
                actions.push(Inject(Reply::InvalidSignature));
                if s.isolated() {
                    actions.extend([
                        Inject(Reply::Conflicting),
                        Inject(Reply::Unrelated),
                        Inject(Reply::Unconfirmed),
                    ]);
                }
            }
            Pull::Staged { stale, .. } => {
                actions.push(MembershipTurn);
                if !stale {
                    actions.push(AdvanceRevision);
                }
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        use Action::*;
        let mut s = last.clone();
        let fault = self.0.proposal();
        match action {
            LearnYAtA | LearnXAtB | LearnYAtX => {
                let (site, issuer, member) = if action == LearnXAtB {
                    (&mut s.b, &*A, &*X)
                } else if action == LearnYAtA {
                    (&mut s.a, &*B, &*Y)
                } else {
                    (&mut s.x, &*B, &*Y)
                };
                if !permits_grant(issuer, member, &site.pins, &site.removed) {
                    return None;
                }
                site.pins.push(member.clone());
                if action == LearnYAtX {
                    s.evidence = Evidence::Grant;
                    if fault == Some(Fault::MissConflict) {
                        s.pull = Pull::Idle;
                    }
                }
            }
            ForgetYAtB => forget(&mut s.b, &Y),
            ConsultB => {
                if fault == Some(Fault::IgnoreWarningIssuer)
                    || releases_warning(&A, &B, &B, &s.x.removed)
                {
                    s.unauthorized |= !denied(&s.x, &A);
                    forget(&mut s.x, &Y);
                    s.accepted = true;
                }
            }
            ForgetY => forget(&mut s.a, &Y),
            ForgetX => forget(&mut s.a, &X),
            RemoveIssuer => forget(&mut s.x, &A),
            Request => s.pull = Pull::Requested,
            Lose => {
                s.pull = if fault == Some(Fault::ParkRetry) {
                    Pull::Idle
                } else {
                    Pull::Armed
                };
            }
            Receive | Incomplete | Inject(_) => {
                let reply = if let Inject(reply) = action {
                    reply
                } else {
                    let scope = self.scope(last)?;
                    s.unauthorized |= denied(&last.a, &X) && scope != Visit::Refusal;
                    match scope {
                        Visit::Refusal => Reply::Refusal,
                        Visit::Inventory => {
                            s.leaked_inventory |= disputed(&last.a) || last.isolated();
                            s.pull = Pull::Armed;
                            return Some(s);
                        }
                        Visit::Conflict => Reply::Warning,
                        Visit::Resolution(_) => Reply::SignedY,
                    }
                };
                s.pull = Pull::Staged {
                    reply,
                    complete: action != Incomplete,
                    stale: false,
                };
            }
            AdvanceRevision => {
                let Pull::Staged { stale, .. } = &mut s.pull else {
                    return None;
                };
                *stale = true;
            }
            MembershipTurn => {
                let Pull::Staged {
                    reply,
                    complete,
                    stale,
                } = s.pull
                else {
                    return None;
                };
                let current = active(&s.x, &A) || fault == Some(Fault::StaleIssuer);
                let changed = stale && fault != Some(Fault::StaleRevision);
                let mode = import(0, u64::from(changed), current, complete);
                s.pull = Pull::Armed;
                if mode == Import::Refuse {
                    return Some(s);
                }
                let verified = match reply {
                    Reply::Refusal => {
                        if fault != Some(Fault::IgnoreRefusal) {
                            forget(&mut s.x, &X);
                        }
                        return Some(s);
                    }
                    Reply::Warning | Reply::SignedY => true,
                    Reply::Conflicting => fault == Some(Fault::SelectRivalOnly),
                    Reply::InvalidSignature => fault == Some(Fault::TrustInvalid),
                    Reply::Unconfirmed => fault == Some(Fault::TrustUnconfirmed),
                    Reply::Unrelated => fault == Some(Fault::TrustUnrelated),
                };
                if !verified {
                    return Some(s);
                }
                if !s.isolated() {
                    s.unauthorized |= stale || denied(&last.x, &A) || reply != Reply::Warning;
                    s.evidence = Evidence::Warning;
                    if fault == Some(Fault::PinRival) {
                        s.x.pins.push(Y.clone());
                    }
                } else if mode == Import::Complete || fault == Some(Fault::TrustPartial) {
                    s.unauthorized |=
                        stale || denied(&last.x, &A) || !complete || reply != Reply::SignedY;
                    forget(&mut s.x, &Y);
                    s.accepted = true;
                }
            }
            RestartX => {
                let mut pins = vec![A.clone(), B.clone(), X.clone()];
                if s.evidence == Evidence::Grant {
                    pins.push(Y.clone());
                }
                merge(&mut s.x.removed, &mut pins, &[]);
                s.x.pins = pins;
                if fault == Some(Fault::LoseWarning) && s.evidence == Evidence::Warning {
                    s.evidence = Evidence::Unknown;
                }
                s.pull = Pull::Armed;
            }
        }
        Some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(LINKS, |m: &Self, s: &State| {
                let x = m.links(s, &X, &s.x);
                [(&*A, &s.a), (&*B, &s.b)].into_iter().all(|(entry, site)| {
                    let links = m.links(s, entry, site);
                    [&*X, &*Y].into_iter().all(|peer| {
                        (!disputed(site) && !denied(site, peer)) || !links.contains(peer)
                    })
                }) && (!s.isolated() || x.is_empty())
                    && (!denied(&s.x, &A) || !x.contains(&A))
                    && (!denied(&s.x, &X) || x.is_empty())
                    && (!s.accepted || denied(&s.x, &X) || (x.contains(&B) && !x.contains(&Y)))
            }),
            Property::always(VOLUMES, |m: &Self, s: &State| {
                [&s.a, &s.b, &s.x].into_iter().all(|site| {
                    !disputed(site)
                        || [&*X, &*Y]
                            .into_iter()
                            .all(|member| m.holders(site, false, false).contains(&member.id))
                })
            }),
            Property::always(QUARANTINE, |m: &Self, s: &State| {
                let holders = m.holders(&s.x, s.isolated(), s.evidence == Evidence::Warning);
                !s.isolated()
                    || [&*A, &*B, &*X, &*Y]
                        .into_iter()
                        .all(|member| denied(&s.x, member) || holders.contains(&member.id))
            }),
            Property::always(PRIVATE, |_, s: &State| {
                !s.leaked_inventory && (s.evidence != Evidence::Warning || !s.x.pins.contains(&Y))
            }),
            Property::always(AUTHORITY, |_, s: &State| {
                !s.unauthorized
                    && s.accepted == denied(&s.x, &Y)
                    && (!s.accepted || denied(&s.a, &Y) || (denied(&s.x, &A) && denied(&s.b, &Y)))
            }),
            Property::always(NOTICE, Self::can_warn),
            Property::always(REVOKED, Self::can_withdraw),
            Property::always(PROGRESS, Self::can_repair),
        ]
    }
}

impl Narrated for Conflict {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .filter_map(|(_, a)| a.map(|a| format!("{a:?}")))
            .collect::<Vec<_>>()
            .join(" -> ")
    }
}

#[test]
fn excluded_machine_repairs_only_from_a_current_holder() {
    use Action::*;
    let model = Conflict::default();
    let checker = harness::check(model);
    println!(
        "contested: {} states, maximum depth {}",
        checker.unique_state_count(),
        checker.max_depth()
    );
    checker.assert_properties();
    harness::first_path(
        model,
        "both entries withdraw and X isolates on a private warning",
        |m, s| {
            disputed(&s.a)
                && disputed(&s.b)
                && active(&s.x, &A)
                && s.evidence == Evidence::Warning
                && !s.x.pins.contains(&Y)
                && !s.leaked_inventory
                && m.links(s, &X, &s.x).is_empty()
        },
        true,
        |_| true,
        true,
    )
    .expect("a warning reaches X without a grant");
    let path = harness::follow(
        model,
        &[
            Request,
            LearnYAtA,
            LearnXAtB,
            Lose,
            Request,
            Incomplete,
            MembershipTurn,
            RestartX,
            ForgetY,
            Request,
            Incomplete,
            MembershipTurn,
            Request,
            Lose,
            Request,
            Receive,
            MembershipTurn,
            RestartX,
        ],
    );
    let end = harness::last(&path);
    assert!(end.evidence == Evidence::Warning && end.accepted && active(&end.x, &X));
    let alternate = harness::follow(
        model,
        &[
            LearnXAtB,
            LearnYAtA,
            Request,
            Receive,
            MembershipTurn,
            ForgetYAtB,
            ConsultB,
            RemoveIssuer,
            ConsultB,
            RestartX,
        ],
    );
    let end = harness::last(&alternate);
    assert!(end.accepted && active(&end.x, &X) && !active(&end.x, &A));
    for (fault, property) in [
        (Fault::NoNotice, NOTICE),
        (Fault::IgnoreRefusal, REVOKED),
        (Fault::IgnoreWarningIssuer, AUTHORITY),
        (Fault::RevealInventory, PRIVATE),
        (Fault::PinRival, PRIVATE),
        (Fault::LoseWarning, NOTICE),
        (Fault::ParkRetry, NOTICE),
        (Fault::OmitWarnedHolder, QUARANTINE),
        (Fault::TrustUnconfirmed, AUTHORITY),
        (Fault::TrustPartial, AUTHORITY),
        (Fault::TrustUnrelated, AUTHORITY),
        (Fault::StaleRevision, AUTHORITY),
        (Fault::ParkRetry, PROGRESS),
        (Fault::MissConflict, PROGRESS),
        (Fault::ServeForgotten, AUTHORITY),
        (Fault::TrustInvalid, AUTHORITY),
        (Fault::SelectRivalOnly, AUTHORITY),
        (Fault::StaleIssuer, AUTHORITY),
        (Fault::ActiveHoldersOnly, VOLUMES),
        (Fault::DropActiveWhenQuarantined, QUARANTINE),
        (Fault::ActivateOnReceipt, LINKS),
    ] {
        harness::breaks(Conflict(Variant::Proposed(fault)), property);
    }
    // The shortest failure can be a warning or an ordinary visit. Also
    // require a failure that actually restores a warned caller's links.
    for fault in [
        Fault::ServeForgotten,
        Fault::TrustInvalid,
        Fault::StaleIssuer,
        Fault::StaleRevision,
    ] {
        harness::breaks_where(Conflict(Variant::Proposed(fault)), AUTHORITY, |path| {
            let end = harness::last(path);
            end.evidence == Evidence::Warning && end.accepted
        });
    }
}

#[test]
fn denial_reserves_both_historical_keys_but_releases_the_network() {
    use Standing::*;
    let denial = RemovedMember {
        id: X.id,
        public_key: None,
    };
    let endpoint_alias = Member {
        waypost_key: X.waypost_key,
        ..B.clone()
    };
    let key_alias = Member {
        public_key: X.public_key,
        ..A.clone()
    };
    let same_id = Member {
        id: X.id,
        ..B.clone()
    };
    for rival in [&endpoint_alias, &key_alias, &same_id, &Y] {
        assert!(rivals(&X, rival));
        assert_eq!(
            standings(&[X.clone(), rival.clone()], &[]),
            [Disputed, Disputed]
        );
    }
    let members = [endpoint_alias, Y.clone(), key_alias, X.clone()];
    assert_eq!(standings(&members, &[]), [Disputed; 4]);
    assert_eq!(
        standings(&members, &[denial]),
        [Removed, Active, Removed, Removed]
    );
    let key_only = RemovedMember {
        id: MachineId::parse("f".repeat(32)).unwrap(),
        public_key: Some(X.public_key),
    };
    assert_eq!(
        standings(&members, &[key_only]),
        [Removed, Active, Removed, Removed]
    );
    assert_eq!(
        standings(&[B.clone(), X.clone(), same_id], &[denial]),
        [Removed; 3]
    );
}
