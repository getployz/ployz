//! Two settled grants from different entries overlap. X has a private anchor
//! for A. During quarantine only a verified withdrawal of rival Y may repair X.
//! The network may lose every attempt. Progress asks for a path once it heals.

use ployz_decide::member_removal::{Standing, standings};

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

fn active(site: &Site, member: &Member) -> bool {
    site.pins
        .iter()
        .zip(standings(&site.pins, &site.removed))
        .any(|(pin, standing)| pin == member && standing == Standing::Active)
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Pull {
    #[default]
    Idle,
    Armed,
    Requested,
    SignedY,
    Conflicting,
    Invalid,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    a: Site,
    x: Site,
    pull: Pull,
    // History independent of the record rebuilt on restart.
    learned_at_a: bool,
    learned_at_x: bool,
    accepted: bool,
    unauthorized: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    LearnYAtA,
    LearnYAtX,
    ForgetY,
    ForgetX,
    RemoveIssuer,
    Request,
    Lose,
    Incomplete,
    InvalidSignature,
    ConflictingResolutions,
    Receive,
    MembershipTurn,
    RestartX,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    ParkRetry,
    MissConflict,
    ServeForgotten,
    TrustInvalid,
    SelectRivalOnly,
    StaleIssuer,
    ActiveHoldersOnly,
    DropActiveWhenQuarantined,
    ActivateOnReceipt,
}

#[derive(Clone, Copy, Debug, Default)]
struct Conflict(Variant<Fault>);

const PROGRESS: &str = "a responsive trusted holder can repair X";
const AUTHORITY: &str = "only a trusted holder can serve a signed denial to an admitted peer";
const VOLUMES: &str = "both disputed grants remain possible volume holders";
const QUARANTINE: &str =
    "X still counts undenied A and B as possible volume holders while disputed";
const LINKS: &str = "disputed peers and an excluded local machine have no normal links";

impl Conflict {
    fn holders<'a>(&self, local: &Member, site: &'a Site) -> impl Iterator<Item = &'a Member> {
        let quarantined = !active(site, local);
        site.pins.iter().filter(move |pin| match self.0.proposal() {
            Some(Fault::ActiveHoldersOnly) => active(site, pin),
            Some(Fault::DropActiveWhenQuarantined) if quarantined => !active(site, pin),
            _ => true,
        })
    }

    fn links(&self, s: &State, local: &Member, site: &Site) -> Vec<Member> {
        if self.0.proposal() == Some(Fault::ActivateOnReceipt)
            && local == &*X
            && s.pull == Pull::SignedY
        {
            return vec![B.clone()];
        }
        site.pins
            .iter()
            .filter(|peer| *peer != local && active(site, local) && active(site, peer))
            .cloned()
            .collect()
    }

    fn can_repair(&self, s: &State) -> bool {
        use Action::*;
        if !disputed(&s.x) || !s.x.pins.contains(&A) || !denied(&s.a, &Y) || denied(&s.a, &X) {
            return true;
        }
        // Drain any delayed invalid reply, then take one successful round.
        let mut current = s.clone();
        for action in [MembershipTurn, Request, Receive, MembershipTurn] {
            let mut offered = Vec::new();
            self.actions(&current, &mut offered);
            if offered.contains(&action) {
                let Some(next) = self.next_state(&current, action) else {
                    return false;
                };
                current = next;
            }
        }
        let links = self.links(&current, &X, &current.x);
        current.accepted && links.contains(&A) && !links.contains(&Y)
    }
}

impl Model for Conflict {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let mut s = State::default();
        for site in [&mut s.a, &mut s.x] {
            site.pins = vec![A.clone(), B.clone()];
            assert!(permits_grant(&A, &X, &site.pins, &site.removed));
            site.pins.push(X.clone());
        }
        vec![s]
    }

    fn actions(&self, s: &State, actions: &mut Vec<Action>) {
        use Action::*;
        if !s.learned_at_a {
            actions.push(LearnYAtA);
        }
        if !s.learned_at_x {
            actions.push(LearnYAtX);
        }
        if s.a.pins.contains(&Y) {
            actions.push(ForgetY);
        }
        if s.a.pins.contains(&X) {
            actions.push(ForgetX);
        }
        if s.x.pins.contains(&A) {
            actions.push(RemoveIssuer);
        }
        actions.push(RestartX);
        match s.pull {
            Pull::Idle => {}
            Pull::Armed => {
                if active(&s.x, &A) {
                    actions.push(Request);
                }
            }
            Pull::Requested => {
                actions.extend([Lose, Incomplete, InvalidSignature, ConflictingResolutions]);
                if (active(&s.a, &X) || self.0.proposal() == Some(Fault::ServeForgotten))
                    && denied(&s.a, &Y)
                {
                    actions.push(Receive);
                }
            }
            Pull::SignedY | Pull::Conflicting | Pull::Invalid => actions.push(MembershipTurn),
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        use Action::*;
        let mut s = last.clone();
        match action {
            LearnYAtA | LearnYAtX => {
                let site = if action == LearnYAtA {
                    &mut s.a
                } else {
                    &mut s.x
                };
                if !permits_grant(&B, &Y, &site.pins, &site.removed) {
                    return None;
                }
                site.pins.push(Y.clone());
                if action == LearnYAtX {
                    s.learned_at_x = true;
                    if self.0.proposal() != Some(Fault::MissConflict) {
                        s.pull = Pull::Armed;
                    }
                } else {
                    s.learned_at_a = true;
                }
            }
            ForgetY => forget(&mut s.a, &Y),
            ForgetX => forget(&mut s.a, &X),
            RemoveIssuer => forget(&mut s.x, &A),
            Request => s.pull = Pull::Requested,
            Lose | Incomplete => {
                s.pull = if self.0.proposal() == Some(Fault::ParkRetry) {
                    Pull::Idle
                } else {
                    Pull::Armed
                };
            }
            ConflictingResolutions => s.pull = Pull::Conflicting,
            InvalidSignature => s.pull = Pull::Invalid,
            Receive => {
                // A later Forget X cannot recall a reply already on the wire.
                s.unauthorized |= denied(&last.a, &X) || !last.learned_at_a || !denied(&last.a, &Y);
                s.pull = Pull::SignedY;
            }
            MembershipTurn => {
                let current = active(&s.x, &A) || self.0.proposal() == Some(Fault::StaleIssuer);
                let resolution = match s.pull {
                    Pull::SignedY => true,
                    Pull::Conflicting => self.0.proposal() == Some(Fault::SelectRivalOnly),
                    Pull::Invalid => self.0.proposal() == Some(Fault::TrustInvalid),
                    Pull::Idle | Pull::Armed | Pull::Requested => return None,
                };
                if resolution && current {
                    s.unauthorized |= denied(&last.x, &A) || last.pull != Pull::SignedY;
                    forget(&mut s.x, &Y);
                    s.accepted = true;
                    s.pull = Pull::Idle;
                } else {
                    s.pull = Pull::Armed;
                }
            }
            RestartX => {
                // Replay the original grants, including any now withdrawn.
                let mut pins = vec![A.clone(), B.clone(), X.clone()];
                if s.learned_at_x {
                    pins.push(Y.clone());
                }
                merge(&mut s.x.removed, &mut pins, &[]);
                s.x.pins = pins;
                s.pull = if disputed(&s.x) {
                    Pull::Armed
                } else {
                    Pull::Idle
                };
            }
        }
        Some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(LINKS, |m: &Self, s: &State| {
                let a = m.links(s, &A, &s.a);
                let x = m.links(s, &X, &s.x);
                (!disputed(&s.a) || (!a.contains(&X) && !a.contains(&Y)))
                    && (!disputed(&s.x) || x.is_empty())
                    && (!denied(&s.a, &X) || !a.contains(&X))
                    && (!denied(&s.a, &Y) || !a.contains(&Y))
                    && (!denied(&s.x, &A) || !x.contains(&A))
                    && (!s.accepted || (x.contains(&B) && !x.contains(&Y)))
            }),
            Property::always(VOLUMES, |m: &Self, s: &State| {
                [(s.learned_at_a, &*A, &s.a), (s.learned_at_x, &*X, &s.x)]
                    .into_iter()
                    .all(|(learned, local, site)| {
                        !learned
                            || denied(site, &X)
                            || denied(site, &Y)
                            || [&*X, &*Y]
                                .into_iter()
                                .all(|member| m.holders(local, site).any(|h| h == member))
                    })
            }),
            Property::always(QUARANTINE, |m: &Self, s: &State| {
                !s.learned_at_x
                    || denied(&s.x, &Y)
                    || [&*A, &*B].into_iter().all(|member| {
                        denied(&s.x, member) || m.holders(&X, &s.x).any(|h| h == member)
                    })
            }),
            Property::always(AUTHORITY, |_, s: &State| {
                !s.unauthorized
                    && s.accepted == denied(&s.x, &Y)
                    && (!s.accepted || denied(&s.a, &Y))
            }),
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
    let path = harness::follow(
        model,
        &[
            LearnYAtX,
            Request,
            Lose,
            LearnYAtA,
            ForgetY,
            Request,
            Incomplete,
            Request,
            Receive,
            MembershipTurn,
            RestartX,
        ],
    );
    let end = harness::last(&path);
    assert!(end.accepted && active(&end.x, &X) && !active(&end.x, &Y));
    for (fault, property) in [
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
