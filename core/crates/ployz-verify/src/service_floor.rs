//! One Machine's floor for Service `app/api`, and every use of an approval that reads it.
//!
//! The floor lives in the Machine's `ConsumptionLog` (ployzd-core's
//! machine/local_machine/consumption.rs, keyed per Cluster and Service by `floor_key`), so a
//! crash keeps it and loses only work in flight. Each actor step is one floor read or one
//! write of the code it copies, and each read calls the `ployz_decide::service_floor`
//! decision the daemon calls:
//!
//! - A forget (`LocalMachine::forget_versions` in forget.rs, after `version::verify_forget`
//!   in ployz-authority's authority/version.rs, through `ConsumptionLog::raise_floors`):
//!   `raise` at the Machine's floored clock. One is signed at 2, and one eleven minutes
//!   past the clock, as a Device whose clock runs fast signs it.
//! - An admission of a new Container, in three steps: the first floor read
//!   (`ConsumptionLog::admit_versions` from `LocalMachine::approved_versions` through
//!   `versions_admit` in admission.rs for a version; `LocalMachine::rule_floor`, and
//!   `issued_floor` for a picked commit, from `rule_deploy_admitted` in rule_deploy.rs for
//!   a rule, before any evidence branch), the image pull (`Lifecycle::create_admitted`),
//!   then `AdmittedSpec::still_holds` in `Lifecycle::create_admitted` right before Docker
//!   creates it (ployzd-core's docker/lifecycle.rs). The earlier `still_holds` in
//!   `Lifecycle::create_with_admission` only refuses more. The approvals: version V1 signed
//!   at 1, the forget's own version V2 signed at 2, whose first read also raises the floor,
//!   rule R1 issued at 1 and reached through a verified build, rule R2 approved again at 3,
//!   Rp, R2 running a commit a person picked at 1 (explored beside R2 alone), and W, a
//!   version of the sibling Service `app/web` at 1.
//! - An Operator's start of a stopped Container (`Checked::start_checked` through
//!   `LocalMachine::operator_start_refusal` in admission.rs), one `Standing::admits` read of
//!   the admission kept with it (`Lifecycle::admitted_by`, docker/spec_store.rs), which asks
//!   `TrustedKeys::covers_kept` (ployz-authority's authority/trusted_key.rs, through
//!   `scope::allows`) of each kept key: K1, admitted by Device A signing at 1 and CI key B
//!   signing at 3, which opened a Shared value, and KR, admitted under R1.
//! - The removal of key B, B's grant narrowed from its Environment to `app/api` alone, the
//!   clock ticking, and a crash. Narrowed, B still covers `app/api`'s Spec, but no longer
//!   the Shared value K1 opened.
//!
//! What a check passed at its read stands until Docker acts on it. A forget that lands in
//! between is the accepted handoff race, so the properties hold each check to the floor it
//! read, never to a later one.
//!
//! Out of scope: a second Machine (each one decides alone), the forget fan-out, the
//! signature checks before the floor (the authority tests cover them), session signatures
//! and the lapse filter `admit_versions` runs before `admit`, a rule build's grant
//! (`admit_rule_grant`, `check_rule_build`, `consume_rule_proof`), Full access and Local
//! creations, `Check` reads that raise nothing, `AdmittedBy::Legacy` starts, and the start
//! of a pre-upgrade copy with no kept admission that its own run handed off
//! (`operator_start_refusal`, covered by verify-stop-first-restore).

use std::{collections::BTreeMap, fmt::Write as _, sync::OnceLock};

use ployz_core::{
    Namespace, QualifiedService, SealedScope, ServiceName,
    authority::{
        Approver, CapSet, Grant, GrantKind, KeyPlace, KeyPlaces, KeyScope, PasskeyApprover,
        PlaceService, Reach, Signer, SigningPublicKey, Timestamp, TrustedGrant, TrustedKeys,
        ValueReach,
    },
};
use ployz_decide::service_floor::{self, Raise};
use stateright::{Model, Property};
use uuid::Uuid;

use crate::harness::Variant;

/// Minutes past the model's epoch.
type Minute = u8;

fn time(minute: Minute) -> Timestamp {
    Timestamp::from_millis(1_800_000_000_000 + u64::from(minute) * 60_000).expect("a safe time")
}

/// The clock stops here, so the forget signed at 2 is never ahead of it.
const LAST_MINUTE: Minute = 2;
const HONEST_FORGET: Minute = 2;
const AHEAD_BY: Minute = 11;

/// A new Container's approval.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Approval {
    V1,
    V2,
    R1,
    R2,
    W,
    /// R2 running a commit a person picked at 1 (`KeptSelected`).
    Rp,
}

const APPROVALS: [Approval; 5] = [
    Approval::V1,
    Approval::V2,
    Approval::R1,
    Approval::R2,
    Approval::W,
];

/// A picked commit beside the rule approved again, apart from the other approvals, since
/// all six together take minutes to explore.
const PICKS: [Approval; 2] = [Approval::R2, Approval::Rp];

impl Approval {
    const fn at(self) -> Minute {
        match self {
            Self::V1 | Self::R1 | Self::W => 1,
            Self::V2 => 2,
            Self::R2 | Self::Rp => 3,
        }
    }

    /// When the person picked the commit a rule runs.
    const fn picked(self) -> Option<Minute> {
        match self {
            Self::Rp => Some(1),
            Self::V1 | Self::V2 | Self::R1 | Self::R2 | Self::W => None,
        }
    }

    const fn sibling(self) -> bool {
        matches!(self, Self::W)
    }

    const fn verified_rule(self) -> bool {
        matches!(self, Self::R1)
    }

    const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Phase {
    Idle,
    /// The first floor read passed.
    Checked,
    /// The image is pulled; `still_holds` is next.
    Pulled,
    Created,
    Refused,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Kept {
    K1,
    Kr,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    clock: Minute,
    /// Persisted.
    floor: Option<Minute>,
    b_trusted: bool,
    /// B's grant holds `app/api` alone, no longer its whole Environment.
    b_narrowed: bool,
    admissions: [Phase; 6],
    started: [Option<bool>; 2],
    honest_forgets: u8,
    ahead_forgets: u8,
    crashed: bool,
    /// Ghost: the signed time of every forget the Machine took.
    taken: Vec<Minute>,
    /// Ghost: the highest floor so far.
    highest: Option<Minute>,
    /// Ghost: a create or start passed its last read under an approval that read forgot.
    used_below: bool,
    /// Ghost: a start passed while no kept key that still signs at or past the floor
    /// covers the Container alone.
    started_uncovered: bool,
    /// Ghost: an admission passed its first read, and pulled, under an approval that read
    /// forgot.
    pulled_below: bool,
    /// Ghost: a forget past the guard was refused.
    ahead_refused: bool,
    /// Ghost: a check refused an admission whose first read passed.
    recheck_refused: bool,
    /// Ghost: each approval's create passed while `app/api` had a floor.
    created_over_floor: [bool; 6],
}

impl State {
    fn phase(&self, approval: Approval) -> Phase {
        *self
            .admissions
            .get(approval.index())
            .expect("an approval slot")
    }

    fn phase_mut(&mut self, approval: Approval) -> &mut Phase {
        self.admissions
            .get_mut(approval.index())
            .expect("an approval slot")
    }

    fn start_mut(&mut self, kept: Kept) -> &mut Option<bool> {
        self.started.get_mut(kept as usize).expect("a kept slot")
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Forget,
    ForgetAhead,
    Check(Approval),
    Pull(Approval),
    Create(Approval),
    Start(Kept),
    RemoveB,
    NarrowB,
    Tick,
    Crash,
}

/// One change to the code as it ships, each a guard this model shows is needed.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    /// `still_holds` and `Standing::admits` skip the floor.
    DropRecheck,
    /// `rule_floor` runs only for a build checked online, not for a verified build.
    RuleFloorOnlyOnline,
    /// A kept admission keeps one newest time for all its keys, not one per key.
    NewestPerKeys,
    /// A forget past the guard raises the floor to the guard instead of being refused.
    Clamp,
    /// The admission of a version marked to forget leaves the floor to the forget route.
    NoRaiseAtAdmission,
    /// An approval signed at the floor counts as forgotten.
    FloorInclusive,
    /// A rule is refused at every read once its Service has a floor, approved again or not.
    RulesRetiredForGood,
    /// A floor is kept per Cluster, so the sibling reads `app/api`'s.
    FloorPerCluster,
    /// A start asks only whether its keys are trusted, not whether they still cover it.
    TrustOnly,
    /// A rule admission reads the floor at the rule's time only, not at its pick's.
    PickUnfloored,
    /// A start asks whether a key still covers the Service, not the Sealed parts the
    /// Container opened.
    SpecOnly,
}

const ENVIRONMENT: Uuid = Uuid::from_u128(0xe1);
/// The ID `app/api`'s Sealed values are authored under.
const API: u128 = 0xa1;

fn key_a() -> SigningPublicKey {
    Signer::from_seed(&[1; 32]).public()
}

fn key_b() -> SigningPublicKey {
    Signer::from_seed(&[2; 32]).public()
}

/// A CI grant for B in Namespace `app`, over the Environment or `app/api` alone.
fn grant_b(narrowed: bool) -> TrustedGrant {
    TrustedGrant {
        grant: Grant {
            key: key_b(),
            kind: GrantKind::Ci,
            scope: KeyScope {
                caps: CapSet::of(&[ployz_core::authority::Cap::Spec]),
                places: KeyPlaces::Only(vec![KeyPlace {
                    environment: ENVIRONMENT,
                    namespace: Namespace::parse("app").expect("a Namespace"),
                    service: narrowed.then(|| PlaceService {
                        id: Uuid::from_u128(API),
                        name: ServiceName::parse("api").expect("a Service name"),
                    }),
                }]),
            },
            volumes: Vec::new(),
            name: None,
            issued_at: time(0),
        },
        approved_by: PasskeyApprover::Server,
    }
}

/// What K1 reaches: the Shared value it opened, or nothing, as [`Mutation::SpecOnly`]
/// reads it.
fn k1_reach(spec_only: bool) -> Reach {
    Reach {
        values: if spec_only {
            Vec::new()
        } else {
            vec![ValueReach {
                environment: ENVIRONMENT,
                scope: SealedScope::Shared,
            }]
        },
        volumes: Vec::new(),
    }
}

/// `TrustedKeys::covers_kept` for K1's keys A and B, by whether B is trusted, whether it
/// is narrowed, and whether K1's reach is read as [`Mutation::SpecOnly`] does. The
/// decision depends on nothing else in a state, so it is read once per input.
fn covers_kept(b_trusted: bool, b_narrowed: bool, spec_only: bool) -> [bool; 2] {
    static TABLE: OnceLock<BTreeMap<(bool, bool, bool), [bool; 2]>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let api = QualifiedService::parse("app/api").expect("a Service");
        let mut table = BTreeMap::new();
        for bits in 0..8_u8 {
            let [b_trusted, b_narrowed, spec_only] = [0, 1, 2].map(|bit| bits & (1 << bit) != 0);
            let trusted = TrustedKeys::new(
                [ployz_core::DeviceKey::from(key_a())],
                [],
                b_trusted.then(|| grant_b(b_narrowed)),
            );
            let reach = k1_reach(spec_only);
            let covered = [key_a(), key_b()].map(|key| {
                trusted
                    .covers_kept(&Approver::Signing(key), &api, Some(&reach))
                    .is_ok()
            });
            table.insert((b_trusted, b_narrowed, spec_only), covered);
        }
        table
    });
    table
        .get(&(b_trusted, b_narrowed, spec_only))
        .copied()
        .expect("every input is in the table")
}

#[derive(Clone, Copy, Debug)]
struct ServiceFloor {
    variant: Variant<Mutation>,
    /// Explore [`PICKS`] instead of [`APPROVALS`].
    picks: bool,
}

impl ServiceFloor {
    fn approvals(self) -> &'static [Approval] {
        if self.picks { &PICKS } else { &APPROVALS }
    }

    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    /// The floor `approval`'s Service reads: the sibling has none.
    fn floor_for(self, state: &State, approval: Approval) -> Option<Timestamp> {
        if approval.sibling() && !self.has(Mutation::FloorPerCluster) {
            None
        } else {
            state.floor.map(time)
        }
    }

    /// Whether a mutation refuses what the shipped decision let through.
    fn over_refuses(self, approval: Approval, floor: Option<Timestamp>) -> bool {
        let Some(floor) = floor else { return false };
        (self.has(Mutation::FloorInclusive) && time(approval.at()) <= floor)
            || (self.has(Mutation::RulesRetiredForGood)
                && matches!(approval, Approval::R1 | Approval::R2 | Approval::Rp))
    }

    /// The first floor read, as the admission code makes it: the floor it leaves, when it
    /// passes.
    fn first_read(self, state: &State, approval: Approval) -> Option<Option<Timestamp>> {
        let floor = self.floor_for(state, approval);
        let now = time(state.clock);
        let after = match approval {
            _ if approval.verified_rule() && self.has(Mutation::RuleFloorOnlyOnline) => Some(floor),
            Approval::R1 | Approval::R2 | Approval::Rp => self
                .rule_times(approval)
                .into_iter()
                .all(|at| service_floor::admits(time(at), floor, now).is_ok())
                .then_some(floor),
            Approval::V1 | Approval::V2 | Approval::W => {
                let signature = service_floor::Signature {
                    key: (),
                    at: time(approval.at()),
                    signed: time(approval.at()),
                    forget: approval == Approval::V2 && !self.has(Mutation::NoRaiseAtAdmission),
                };
                service_floor::admit(&[signature], floor, now)
                    .ok()
                    .map(|admitted| admitted.floor)
            }
        };
        after.filter(|after| !self.over_refuses(approval, *after))
    }

    /// `Standing::admits` for a new Container's approval.
    fn recheck(self, state: &State, approval: Approval) -> bool {
        if self.has(Mutation::DropRecheck) {
            return true;
        }
        let floor = self.floor_for(state, approval);
        self.rule_times(approval)
            .into_iter()
            .all(|at| service_floor::keys_stand([(true, time(at))], floor))
            && !self.over_refuses(approval, floor)
    }

    /// The times an admission is held to: its own, and a rule's pick's (`issued_floor` in
    /// `rule_deploy_admitted`, `stands(selected.issued_at)` in `Standing::admits`).
    fn rule_times(self, approval: Approval) -> Vec<Minute> {
        let picked = approval
            .picked()
            .filter(|_| !self.has(Mutation::PickUnfloored));
        [approval.at()].into_iter().chain(picked).collect()
    }

    /// Whether K1's key A, or B, covers it alone in `state`, as `Standing::admits` asks.
    fn covers(self, state: &State, key_is_b: bool) -> bool {
        if self.has(Mutation::TrustOnly) {
            return !key_is_b || state.b_trusted;
        }
        let [a, b] = covers_kept(
            state.b_trusted,
            state.b_narrowed,
            self.has(Mutation::SpecOnly),
        );
        if key_is_b { b } else { a }
    }

    /// `Standing::admits` for a kept Container.
    fn standing(self, state: &State, kept: Kept) -> bool {
        let floor = if self.has(Mutation::DropRecheck) {
            None
        } else {
            state.floor.map(time)
        };
        match kept {
            Kept::K1 => {
                let b_at = 3;
                let a_at = if self.has(Mutation::NewestPerKeys) {
                    3
                } else {
                    1
                };
                service_floor::keys_stand(
                    [
                        (self.covers(state, false), time(a_at)),
                        (self.covers(state, true), time(b_at)),
                    ],
                    floor,
                )
            }
            Kept::Kr => service_floor::keys_stand([(true, time(1))], floor),
        }
    }

    /// The truth a read is held to: a trusted key, or the rule, at or past the floor.
    fn truly_stands(state: &State, minutes: &[(bool, Minute)]) -> bool {
        minutes
            .iter()
            .any(|(trusted, at)| *trusted && state.floor.is_none_or(|floor| *at >= floor))
    }

    fn truth_of(state: &State, approval: Approval) -> bool {
        approval.sibling()
            || [approval.at()]
                .into_iter()
                .chain(approval.picked())
                .all(|at| Self::truly_stands(state, &[(true, at)]))
    }

    fn take(self, state: &mut State, signed: Minute) {
        let raised = if self.has(Mutation::Clamp) {
            Ok(Raise::Raised(time(signed.min(state.clock + 10))))
        } else {
            service_floor::raise(state.floor.map(time), time(signed), time(state.clock))
        };
        match raised {
            Ok(Raise::Raised(floor)) => {
                state.taken.push(signed);
                state.floor = Some(minute(floor));
            }
            Ok(Raise::Held(_)) => state.taken.push(signed),
            Err(_) => state.ahead_refused = true,
        }
        state.highest = state.highest.max(state.floor);
    }
}

impl Model for ServiceFloor {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            clock: 0,
            floor: None,
            b_trusted: true,
            b_narrowed: false,
            admissions: [Phase::Idle; 6],
            started: [None; 2],
            honest_forgets: 0,
            ahead_forgets: 0,
            crashed: false,
            taken: Vec::new(),
            highest: None,
            used_below: false,
            started_uncovered: false,
            pulled_below: false,
            ahead_refused: false,
            recheck_refused: false,
            created_over_floor: [false; 6],
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.honest_forgets < 2 {
            actions.push(Action::Forget);
        }
        if state.ahead_forgets < 1 {
            actions.push(Action::ForgetAhead);
        }
        for &approval in self.approvals() {
            match state.phase(approval) {
                Phase::Idle => actions.push(Action::Check(approval)),
                Phase::Checked => actions.push(Action::Pull(approval)),
                Phase::Pulled => actions.push(Action::Create(approval)),
                Phase::Created | Phase::Refused => {}
            }
        }
        for (kept, started) in [Kept::K1, Kept::Kr].into_iter().zip(state.started) {
            if started.is_none() {
                actions.push(Action::Start(kept));
            }
        }
        if state.b_trusted {
            actions.push(Action::RemoveB);
            if !state.b_narrowed {
                actions.push(Action::NarrowB);
            }
        }
        if state.clock < LAST_MINUTE {
            actions.push(Action::Tick);
        }
        if !state.crashed {
            actions.push(Action::Crash);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Forget => {
                state.honest_forgets += 1;
                self.take(&mut state, HONEST_FORGET);
            }
            Action::ForgetAhead => {
                state.ahead_forgets += 1;
                let signed = state.clock + AHEAD_BY;
                self.take(&mut state, signed);
            }
            Action::Check(approval) => {
                let read = self.first_read(&state, approval);
                if let Some(Some(floor)) = read
                    && !approval.sibling()
                    && state.floor.map(time) != Some(floor)
                {
                    state.taken.push(approval.at());
                    state.floor = Some(minute(floor));
                    state.highest = state.highest.max(state.floor);
                }
                let passed = read.is_some();
                state.pulled_below |= passed && !Self::truth_of(&state, approval);
                *state.phase_mut(approval) = if passed {
                    Phase::Checked
                } else {
                    Phase::Refused
                };
            }
            Action::Pull(approval) => *state.phase_mut(approval) = Phase::Pulled,
            Action::Create(approval) => {
                let passed = self.recheck(&state, approval);
                state.used_below |= passed && !Self::truth_of(&state, approval);
                state.recheck_refused |= !passed;
                if passed && state.floor.is_some() {
                    *state
                        .created_over_floor
                        .get_mut(approval.index())
                        .expect("an approval slot") = true;
                }
                *state.phase_mut(approval) = if passed {
                    Phase::Created
                } else {
                    Phase::Refused
                };
            }
            Action::Start(kept) => {
                let passed = self.standing(&state, kept);
                let (trusted, covered) = match kept {
                    Kept::K1 => (
                        [(true, 1), (state.b_trusted, 3)],
                        [(true, 1), (state.b_trusted && !state.b_narrowed, 3)],
                    ),
                    Kept::Kr => ([(true, 1), (false, 0)], [(true, 1), (false, 0)]),
                };
                if passed && !Self::truly_stands(&state, &covered) {
                    if Self::truly_stands(&state, &trusted) {
                        state.started_uncovered = true;
                    } else {
                        state.used_below = true;
                    }
                }
                *state.start_mut(kept) = Some(passed);
            }
            Action::RemoveB => state.b_trusted = false,
            Action::NarrowB => state.b_narrowed = true,
            Action::Tick => state.clock += 1,
            Action::Crash => {
                state.crashed = true;
                for phase in &mut state.admissions {
                    if matches!(phase, Phase::Checked | Phase::Pulled) {
                        *phase = Phase::Idle;
                    }
                }
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let unexplored: &[&str] = if self.picks {
            &[OWN_VERSION_CREATES, SIBLING_CREATES]
        } else {
            &[PICK_REFUSED]
        };
        let mut properties = vec![
            Property::always(NO_USE_BELOW, |_, state: &State| !state.used_below),
            Property::always(NO_PULL_BELOW, |_, state: &State| !state.pulled_below),
            Property::always(NO_START_UNCOVERED, |_, state: &State| {
                !state.started_uncovered
            }),
            Property::always(FLOOR_SIGNED, |_, state: &State| {
                state.floor.is_none_or(|floor| state.taken.contains(&floor))
            }),
            Property::always(FLOOR_RISES, |_, state: &State| state.floor >= state.highest),
            Property::always(FORGET_RAISES, |_, state: &State| {
                state.phase(Approval::V2) == Phase::Idle
                    || state.phase(Approval::V2) == Phase::Refused
                    || state.floor >= Some(Approval::V2.at())
            }),
            Property::sometimes(OWN_VERSION_CREATES, |_, state: &State| {
                created_over_floor(state, Approval::V2)
            }),
            Property::sometimes(RULE_AGAIN_CREATES, |_, state: &State| {
                created_over_floor(state, Approval::R2)
            }),
            Property::sometimes(SIBLING_CREATES, |_, state: &State| {
                created_over_floor(state, Approval::W)
            }),
            Property::sometimes(
                "an admission that passed its first read is refused at the recheck",
                |_, state: &State| state.recheck_refused,
            ),
            Property::sometimes(PICK_REFUSED, |_, state: &State| {
                state.phase(Approval::Rp) == Phase::Refused
                    && state.floor.is_some_and(|floor| floor > 1)
            }),
            Property::sometimes(
                "a forget signed eleven minutes ahead is refused",
                |_, state: &State| state.ahead_refused,
            ),
            Property::sometimes(
                "a kept Container whose post-floor signer was removed is refused",
                |_, state: &State| !state.b_trusted && state.started.first() == Some(&Some(false)),
            ),
            Property::sometimes(
                "a kept Container that opened a Shared value starts over the floor under its post-floor signer's Environment place",
                |_, state: &State| {
                    !state.b_narrowed
                        && state.floor.is_some_and(|floor| floor > 1)
                        && state.started.first() == Some(&Some(true))
                },
            ),
            Property::sometimes(
                "a kept Container that opened a Shared value is refused once its post-floor signer holds only its Service",
                |_, state: &State| {
                    state.b_trusted
                        && state.b_narrowed
                        && state.started.first() == Some(&Some(false))
                },
            ),
        ];
        properties.retain(|property| !unexplored.contains(&property.name));
        properties
    }
}

/// Whether `approval`'s create passed while the floor was set, not merely before a
/// forget that came later.
fn created_over_floor(state: &State, approval: Approval) -> bool {
    state
        .created_over_floor
        .get(approval.index())
        .copied()
        .unwrap_or(false)
}

fn minute(at: Timestamp) -> Minute {
    let minute = (at.as_millis() - time(0).as_millis()) / 60_000;
    Minute::try_from(minute).expect("a model minute")
}

const NO_USE_BELOW: &str =
    "no create or Operator start passes its last floor read under an approval that floor forgot";
const NO_PULL_BELOW: &str = "no admission pulls after a first floor read that forgot its approval";
const NO_START_UNCOVERED: &str = "no Operator start passes unless one kept key still covers the Container alone at or past the floor";
const FLOOR_SIGNED: &str = "the floor is always the signed time of a forget this Machine took";
const FLOOR_RISES: &str = "the floor never falls";
const FORGET_RAISES: &str =
    "an admitted version marked to forget has raised the floor to its own time";
const OWN_VERSION_CREATES: &str = "the forget's own version creates over the floor it raised";
const RULE_AGAIN_CREATES: &str = "a rule approved again after the forget creates over the floor";
const SIBLING_CREATES: &str = "the sibling Service, at no floor, creates while app/api has one";
const PICK_REFUSED: &str = "a rule approved again is refused for a commit picked before the floor";

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), reads_as);
        led_by = *action;
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    clock={} floor={:?} b_trusted={} b_narrowed={} admissions={:?} started={:?}",
            state.clock,
            state.floor,
            state.b_trusted,
            state.b_narrowed,
            state.admissions,
            state.started
        );
    }
    story
}

fn reads_as(action: Action) -> String {
    match action {
        Action::Forget => format!("forget_versions: raise to {HONEST_FORGET}"),
        Action::ForgetAhead => format!("forget_versions: raise to the clock plus {AHEAD_BY}"),
        Action::Check(approval) => format!("{approval:?}: the first floor read"),
        Action::Pull(approval) => format!("{approval:?}: the image pull"),
        Action::Create(approval) => {
            format!("{approval:?}: still_holds in create_admitted, then Docker creates")
        }
        Action::Start(kept) => format!("{kept:?}: Checked::start_checked reads Standing::admits"),
        Action::RemoveB => "key B is removed".to_owned(),
        Action::NarrowB => "key B's grant is narrowed to app/api alone".to_owned(),
        Action::Tick => "the clock ticks".to_owned(),
        Action::Crash => "the daemon crashes; the floor stays".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check, first_break};
    use stateright::Checker;

    impl Narrated for ServiceFloor {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn mutated(mutation: Mutation) -> ServiceFloor {
        ServiceFloor {
            variant: Variant::Proposed(mutation),
            picks: false,
        }
    }

    /// Every interleaving of the forgets, the admissions, the kept starts, a key removal,
    /// the clock and a crash keeps every property, and every `sometimes` is reached.
    #[test]
    fn no_approval_below_the_floor_is_used_once_the_floor_is_read() {
        let checker = check(ServiceFloor {
            variant: Variant::Shipped,
            picks: false,
        });
        println!("as shipped: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// Without the floor in `still_holds`, V1 passes its first read before the forget and
    /// is created after it.
    #[test]
    fn the_recheck_reads_the_floor() {
        breaks(mutated(Mutation::DropRecheck), NO_USE_BELOW);
    }

    /// A verified build of R1 that skips the floor pulls after the forget. The recheck
    /// still refuses its create, so this guard spares only the pull.
    #[test]
    fn a_verified_build_reads_the_floor_too() {
        breaks(mutated(Mutation::RuleFloorOnlyOnline), NO_PULL_BELOW);
    }

    /// With one newest time for both keys, K1 starts under key A, which signed before the
    /// floor, once key B, which signed after it, is removed.
    #[test]
    fn each_key_keeps_its_own_time() {
        breaks(mutated(Mutation::NewestPerKeys), NO_USE_BELOW);
    }

    /// Reading only trust, K1 starts under B once B holds only `app/api` and a forget left
    /// A below the floor.
    #[test]
    fn a_start_asks_whether_its_key_still_covers_it() {
        breaks(mutated(Mutation::TrustOnly), NO_START_UNCOVERED);
    }

    /// Checking only the Service, K1 starts under B once B holds only `app/api`, though it
    /// opened a Shared value.
    #[test]
    fn a_start_asks_for_every_sealed_part_the_container_opened() {
        breaks(mutated(Mutation::SpecOnly), NO_START_UNCOVERED);
    }

    /// A clamp raises the floor to a time no forget was signed at, and each resend would
    /// raise it again.
    #[test]
    fn a_forget_ahead_is_refused_not_clamped() {
        breaks(mutated(Mutation::Clamp), FLOOR_SIGNED);
    }

    /// Reading the floor only at the rule's time, a commit picked before the forget is
    /// created under the rule approved again after it.
    #[test]
    fn a_picked_commit_reads_the_floor_too() {
        breaks(
            ServiceFloor {
                variant: Variant::Proposed(Mutation::PickUnfloored),
                picks: true,
            },
            NO_USE_BELOW,
        );
    }

    /// A rule approved again and a commit picked under it keep every property, each held to
    /// the floor at both its times.
    #[test]
    fn a_picked_commit_is_held_to_the_floor_at_both_times() {
        let checker = check(ServiceFloor {
            variant: Variant::Shipped,
            picks: true,
        });
        println!("picks: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// When only the forget route raises the floor, V2 is admitted while V1 still could be.
    #[test]
    fn a_deploy_marked_to_forget_raises_the_floor_as_it_is_admitted() {
        breaks(mutated(Mutation::NoRaiseAtAdmission), FORGET_RAISES);
    }

    fn unreached(mutation: Mutation, witness: &'static str) {
        assert!(
            first_break(mutated(mutation), witness, |_| true, false).is_none(),
            "{witness} is reached under {mutation:?}"
        );
    }

    /// Each witness of a creation after the forget is unreached once the decision it
    /// shows refuses too much, so none is met by a creation before the forget.
    #[test]
    fn each_creation_after_the_forget_needs_the_decision_it_witnesses() {
        unreached(Mutation::FloorInclusive, OWN_VERSION_CREATES);
        unreached(Mutation::RulesRetiredForGood, RULE_AGAIN_CREATES);
        unreached(Mutation::FloorPerCluster, SIBLING_CREATES);
    }
}
