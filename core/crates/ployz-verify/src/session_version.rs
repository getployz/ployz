//! Session receipts over one signing window: an issuing Server witnesses a bundle and
//! records the admission of one exact version while the session is live, keeps each
//! receipt before it answers, and another Server takes the work after the window only by
//! the receipt for its own purpose, from a Member it still trusts.
//!
//! The issuer's decisions are `ployz_decide::session_version`, which
//! `ConsumptionLog::admit_versions` in ployzd-core's `consumption.rs` applies. Every receipt
//! is a real one: `receipt::issue` signs each fixture once, and the receiver's answer is
//! `Signed::evidence` and `InSession::receipt_holds` on a real `Signed` with the proof the
//! adversary placed in it, computed once per model for each placement and roster. The
//! receipt a version step reads mirrors `open_step` in ployz-authority's `proposal.rs`, the
//! branch on `ServiceVersion::RECEIPT`, which no public function exposes.
//!
//! Bounds: one session grant; one bundle with two version steps, V and its sibling S; one
//! issuer A whose clock is inside the window or past it and can be rolled back once; one
//! receiver B past the window. Cloud carries any receipt it holds in any sidecar of any of
//! the three statements.

use std::{collections::BTreeMap, fmt, sync::Arc, sync::LazyLock};

use ployz_core::{
    DeviceCode, MachineId, MachineSubnet, SealingPublicKey, WaypostPublicKey, WireGuardPublicKey,
    authority::{
        Evidence, GrantDigest, InSession, Installation, Member, OwnPrompt, ProposalApproval,
        ReceiptProof, ReceiptPurpose, ReceiptTrust, Receipted, ServiceVersion, SessionClock,
        SessionGrant, SessionWitness, Signed, SignedBodyDigest, Signer, SigningPublicKey,
        Statement, Timestamp, VersionBodyDigest, receipt,
    },
};
use ployz_decide::session_version::{self, Window};
use stateright::{Model, Property};

use crate::harness::Narrated;

const MINUTE: u64 = 60_000;
const ISSUED: u64 = 10 * MINUTE;
const IN: u64 = ISSUED + MINUTE;
const LATE: u64 = ISSUED + 20 * MINUTE;
const BUNDLE: &str = "bundle: place V and S";
const VERSIONS: [&str; 2] = ["version V", "version S"];

/// What a receipt answers for: the bundle's witness, or the admission of one step.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Subject {
    Bundle,
    V,
    S,
}

const SUBJECTS: [Subject; 3] = [Subject::Bundle, Subject::V, Subject::S];

impl Subject {
    const fn bit(self) -> u8 {
        1 << self as u8
    }

    fn body(self) -> &'static str {
        match self {
            Self::Bundle => BUNDLE,
            Self::V => VERSIONS[0],
            Self::S => VERSIONS[1],
        }
    }
}

/// A receipt A issued: its subject and A's clock reading, inside the window or past it.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
struct Issued {
    subject: Subject,
    late: bool,
}

const ISSUES: [Issued; 6] = [
    Issued {
        subject: Subject::Bundle,
        late: false,
    },
    Issued {
        subject: Subject::Bundle,
        late: true,
    },
    Issued {
        subject: Subject::V,
        late: false,
    },
    Issued {
        subject: Subject::V,
        late: true,
    },
    Issued {
        subject: Subject::S,
        late: false,
    },
    Issued {
        subject: Subject::S,
        late: true,
    },
];

impl Issued {
    const fn bit(self) -> u8 {
        1 << (self.subject as u8 * 2 + self.late as u8)
    }

    const fn of(self, set: u8) -> bool {
        set & self.bit() != 0
    }
}

/// Where Cloud puts a receipt when it presents work to B.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    BundleWitness,
    StepWitness,
    StepAdmission,
}

/// One change to the shipped code, whose guard the model shows is load-bearing.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Broken {
    /// B takes a version after its window with no receipt.
    AnyAfterWindow,
    /// A keeps an admission receipt for a preview.
    ReceiptsPreview,
    /// A version step reads the bundle's witness, as if `ServiceVersion::RECEIPT` were a
    /// witness.
    BundleWitnessStands,
    /// B takes an admission receipt for any step of the bundle, not the body in hand.
    AnySibling,
    /// A decides the window before its commit, so an End can land in between.
    StaleWindow,
    /// A's clock floor lives in memory, so a restart and a clock rollback reopen the window.
    FloorInMemory,
    /// A answers a witness before it keeps the receipt.
    ReplyBeforeKeep,
    /// A resent witness is checked for the window before A looks up the kept receipt.
    CheckBeforeKept,
    /// B still takes receipts from a Member removed from its roster.
    TrustsRemoved,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Op {
    Witness,
    Admit { version: Subject, records: bool },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Pending {
    op: Op,
    /// The window A read when the request arrived.
    window: Window,
    /// The witness A already answered, under `ReplyBeforeKeep`.
    sent: Option<Issued>,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    late: bool,
    raw_late: bool,
    rolled_back: bool,
    floor_late: bool,
    ended: bool,
    offline: bool,
    removed: bool,
    pending: Option<Pending>,
    kept: u8,
    in_flight: u8,
    held: u8,
    lost: u8,
    recorded_live: u8,
    took: u8,
    restarted: bool,
    // Ghosts.
    saw_over: bool,
    kept_over: bool,
    took_from_removed: bool,
    raced_refused: bool,
    refetched_witness: bool,
    fetched_after_restart: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Begin(Op),
    Commit,
    Restart,
    Ask(Subject),
    Deliver(Issued),
    Lose(Issued),
    End,
    Tick,
    Rollback,
    Offline,
    Remove,
    Present {
        target: Subject,
        place: Place,
        proof: Option<Issued>,
    },
}

/// The receipts, keys and statements every model shares.
struct Fixture {
    installation: Installation,
    issuer: Member,
    receiver: Member,
    grant: SessionGrant,
    digest: GrantDigest,
    proofs: BTreeMap<Issued, ReceiptProof>,
    bundle: Signed<ProposalApproval>,
    step: Signed<ServiceVersion>,
}

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis).expect("a fixture time")
}

fn server(seed: u8) -> (Member, Signer) {
    let signer = Signer::from_seed(&[seed; 32]);
    let member = Member {
        id: MachineId::parse(format!("{seed:02x}").repeat(16)).expect("a fixture id"),
        public_key: WireGuardPublicKey([seed; 32]),
        waypost_key: WaypostPublicKey(*signer.public().as_bytes()),
        subnet: MachineSubnet::parse(format!("10.210.{seed}.0/24")).expect("a fixture subnet"),
    };
    (member, signer)
}

fn version(subject: Subject) -> VersionBodyDigest {
    VersionBodyDigest::of_body(subject.body())
}

static FIXTURE: LazyLock<Fixture> = LazyLock::new(|| {
    let cluster = SealingPublicKey::from_bytes([9; 32]);
    let installation = Installation {
        root: MachineId::parse("a".repeat(32)).expect("a fixture root"),
        network: "10.210.0.0/16".parse().expect("a fixture network"),
        cluster,
    };
    let (issuer, signer) = server(1);
    let (receiver, _) = server(2);
    let grant = SessionGrant {
        cluster,
        key: SigningPublicKey::from_bytes([21; 32]),
        issued_at: at(ISSUED),
        expires_at: at(ISSUED + 15 * MINUTE),
        signer: OwnPrompt::Passkey,
    };
    let digest = GrantDigest::of(&Signed::unsigned(&grant).expect("a fixture grant"));
    let witness = SessionWitness {
        grant: digest,
        signed: SignedBodyDigest::of(BUNDLE),
    };
    let proofs = ISSUES
        .iter()
        .map(|issued| {
            let receipted = match issued.subject {
                Subject::Bundle => Receipted::Witness(witness),
                step @ (Subject::V | Subject::S) => Receipted::Admission {
                    witness,
                    version: version(step),
                },
            };
            let at = at(if issued.late { LATE } else { IN });
            let proof = receipt::issue(receipted, installation, &issuer, &signer, at)
                .expect("the issuer signs with its Waypost key");
            (*issued, proof)
        })
        .collect();
    let blank = r#"{"body":"","signatures":[]}"#;
    let mut bundle: Signed<ProposalApproval> = serde_json::from_str(blank).expect("a bundle");
    bundle.body = BUNDLE.into();
    Fixture {
        installation,
        issuer,
        receiver,
        grant,
        digest,
        proofs,
        bundle,
        step: serde_json::from_str(blank).expect("a step"),
    }
});

impl Fixture {
    /// Whether B, past the window, finds the receipt Cloud placed for `target` holds, with
    /// A on its roster or not.
    fn receipted(
        &self,
        broken: Option<Broken>,
        (target, place, proof): (Subject, Place, Option<Issued>),
        trusts_issuer: bool,
    ) -> bool {
        let proof = proof.and_then(|issued| self.proofs.get(&issued).copied());
        let mut bundle = self.bundle.clone();
        let mut step = self.step.clone();
        step.body = target.body().into();
        match place {
            Place::BundleWitness => bundle.witness = proof,
            Place::StepWitness => step.witness = proof,
            Place::StepAdmission => step.admission = proof,
        }
        let receipt = match target {
            Subject::Bundle => bundle.evidence(),
            Subject::V | Subject::S
                if ServiceVersion::RECEIPT == ReceiptPurpose::Admission
                    && broken != Some(Broken::BundleWitnessStands) =>
            {
                step.evidence()
            }
            Subject::V | Subject::S => bundle.evidence(),
        };
        let mut issuers = vec![self.receiver.clone()];
        if trusts_issuer {
            issuers.push(self.issuer.clone());
        }
        let clock = SessionClock {
            cluster: self.installation.cluster,
            now: at(LATE),
            ended: Vec::new(),
            receipts: Some(ReceiptTrust {
                installation: self.installation,
                issuers,
            }),
        };
        let holds = |receipt| {
            InSession {
                passkey: DeviceCode::hashing(b"passkey"),
                grant: self.grant.clone(),
                digest: self.digest,
                signed: SignedBodyDigest::of(BUNDLE),
                at: None,
                receipt,
            }
            .receipt_holds(&clock)
        };
        match receipt {
            Some(Evidence::Admission { proof, .. }) if broken == Some(Broken::AnySibling) => {
                [Subject::V, Subject::S].into_iter().any(|sibling| {
                    holds(Some(Evidence::Admission {
                        proof,
                        version: version(sibling),
                    }))
                })
            }
            receipt => holds(receipt),
        }
    }
}

type Key = (Subject, Place, Option<Issued>, bool);

#[derive(Clone)]
struct SessionVersion {
    broken: Option<Broken>,
    receipted: Arc<BTreeMap<Key, bool>>,
}

impl fmt::Debug for SessionVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SessionVersion {{ broken: {:?} }}", self.broken)
    }
}

fn places(target: Subject) -> &'static [Place] {
    match target {
        Subject::Bundle => &[Place::BundleWitness],
        Subject::V | Subject::S => &[
            Place::BundleWitness,
            Place::StepWitness,
            Place::StepAdmission,
        ],
    }
}

fn proofs() -> impl Iterator<Item = Option<Issued>> {
    std::iter::once(None).chain(ISSUES.iter().copied().map(Some))
}

impl SessionVersion {
    fn new(broken: Option<Broken>) -> Self {
        let mut receipted = BTreeMap::new();
        for target in SUBJECTS {
            for &place in places(target) {
                for proof in proofs() {
                    for trusts in [true, false] {
                        let key = (target, place, proof, trusts);
                        receipted.insert(
                            key,
                            FIXTURE.receipted(broken, (target, place, proof), trusts),
                        );
                    }
                }
            }
        }
        Self {
            broken,
            receipted: Arc::new(receipted),
        }
    }

    fn shipped() -> Self {
        Self::new(None)
    }

    fn is(&self, broken: Broken) -> bool {
        self.broken == Some(broken)
    }

    /// A's floored clock, kept as its floor, as the window it opens for the session.
    fn read(state: &mut State) -> Window {
        let late = state.raw_late || state.floor_late;
        state.floor_late = late;
        state.saw_over |= late || state.ended;
        Window::of(state.ended, !late)
    }

    fn keep(state: &mut State, subject: Subject) -> Issued {
        let issued = Issued {
            subject,
            late: state.floor_late,
        };
        state.kept_over |= state.saw_over;
        state.kept |= issued.bit();
        issued
    }

    fn kept(state: &State, subject: Subject) -> Option<Issued> {
        ISSUES
            .into_iter()
            .find(|issued| issued.subject == subject && issued.of(state.kept))
    }

    /// A witness as A answers it: the kept receipt, or a new one while the window is live.
    fn witness(&self, state: &mut State, window: Window) -> Option<Issued> {
        let live = matches!(window, Window::Live);
        if self.is(Broken::CheckBeforeKept) && !live {
            return None;
        }
        match Self::kept(state, Subject::Bundle) {
            Some(kept) => Some(kept),
            None if live => Some(Self::keep(state, Subject::Bundle)),
            None => None,
        }
    }

    fn commit(&self, state: &mut State, pending: Pending) {
        let read = Self::read(state);
        let window = if self.is(Broken::StaleWindow) {
            pending.window
        } else {
            read
        };
        match pending.op {
            Op::Witness if self.is(Broken::ReplyBeforeKeep) => {
                if let Some(sent) = pending.sent {
                    state.kept_over |= state.saw_over && !sent.of(state.kept);
                    state.kept |= sent.bit();
                }
            }
            Op::Witness => {
                if let Some(issued) = self.witness(state, window) {
                    state.in_flight |= issued.bit();
                    state.refetched_witness |=
                        issued.of(state.lost) && matches!(window, Window::Over);
                }
            }
            Op::Admit { version, records } => {
                if !session_version::stands(window, false) {
                    state.raced_refused |= matches!(pending.window, Window::Live) && state.ended;
                    return;
                }
                let keeps = if self.is(Broken::ReceiptsPreview) {
                    session_version::keeps_receipt(window, true)
                } else {
                    session_version::keeps_receipt(window, records)
                };
                if records && matches!(window, Window::Live) {
                    state.recorded_live |= version.bit();
                }
                if keeps && Self::kept(state, version).is_none() {
                    Self::keep(state, version);
                }
            }
        }
    }
}

impl Model for SessionVersion {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if !state.offline {
            if state.pending.is_none() {
                actions.push(Action::Begin(Op::Witness));
                for version in [Subject::V, Subject::S] {
                    for records in [true, false] {
                        actions.push(Action::Begin(Op::Admit { version, records }));
                    }
                }
            } else {
                actions.push(Action::Commit);
            }
            actions.extend([Action::Restart, Action::End]);
            actions.extend([Subject::V, Subject::S].map(Action::Ask));
        }
        for issued in ISSUES
            .into_iter()
            .filter(|issued| issued.of(state.in_flight))
        {
            actions.extend([Action::Deliver(issued), Action::Lose(issued)]);
        }
        actions.extend([
            Action::Tick,
            Action::Rollback,
            Action::Offline,
            Action::Remove,
        ]);
        if state.late {
            for target in SUBJECTS {
                for &place in places(target) {
                    for proof in proofs().filter(|proof| proof.is_none_or(|p| p.of(state.held))) {
                        actions.push(Action::Present {
                            target,
                            place,
                            proof,
                        });
                    }
                }
            }
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Begin(op) => {
                let window = Self::read(&mut next);
                let sent = match op {
                    Op::Witness if self.is(Broken::ReplyBeforeKeep) => {
                        let sent = match Self::kept(&next, Subject::Bundle) {
                            Some(kept) => Some(kept),
                            None if matches!(window, Window::Live) => Some(Issued {
                                subject: Subject::Bundle,
                                late: next.floor_late,
                            }),
                            None => None,
                        };
                        if let Some(sent) = sent {
                            next.in_flight |= sent.bit();
                        }
                        sent
                    }
                    Op::Witness | Op::Admit { .. } => None,
                };
                next.pending = Some(Pending { op, window, sent });
            }
            Action::Commit => {
                let pending = next.pending.take()?;
                self.commit(&mut next, pending);
            }
            Action::Restart => {
                next.pending = None;
                if self.is(Broken::FloorInMemory) {
                    next.floor_late = false;
                }
                next.restarted |= next.kept != 0;
            }
            Action::Ask(version) => {
                let kept = Self::kept(&next, version)?;
                next.in_flight |= kept.bit();
                next.fetched_after_restart |= next.restarted;
            }
            Action::Deliver(issued) => {
                next.in_flight &= !issued.bit();
                next.held |= issued.bit();
            }
            Action::Lose(issued) => {
                next.in_flight &= !issued.bit();
                next.lost |= issued.bit();
            }
            Action::End => {
                next.ended = true;
                next.saw_over = true;
            }
            Action::Tick => {
                next.late = true;
                next.raw_late = true;
            }
            Action::Rollback => {
                if !state.late || state.rolled_back {
                    return None;
                }
                next.raw_late = false;
                next.rolled_back = true;
            }
            Action::Offline => next.offline = true,
            Action::Remove => next.removed = true,
            Action::Present {
                target,
                place,
                proof,
            } => {
                let trusts = !state.removed || self.is(Broken::TrustsRemoved);
                let receipted = *self.receipted.get(&(target, place, proof, trusts))?;
                let stands = self.is(Broken::AnyAfterWindow)
                    || session_version::stands(Window::Over, receipted);
                if stands {
                    next.took |= target.bit();
                    next.took_from_removed |= receipted && state.removed;
                }
            }
        }
        (next != *state).then_some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(VERSION_BY_ITS_ADMISSION, |_, state: &State| {
                let versions = Subject::V.bit() | Subject::S.bit();
                state.took & versions & !state.recorded_live == 0
            }),
            Property::always(BUNDLE_BY_ITS_WITNESS, |_, state: &State| {
                let witnessed = Issued {
                    subject: Subject::Bundle,
                    late: false,
                };
                state.took & Subject::Bundle.bit() == 0 || witnessed.of(state.kept)
            }),
            Property::always(NOT_FROM_REMOVED, |_, state: &State| {
                !state.took_from_removed
            }),
            Property::always(NOTHING_KEPT_OVER, |_, state: &State| !state.kept_over),
            Property::always(HELD_IS_KEPT, |_, state: &State| {
                let keeping = state.pending.and_then(|pending| pending.sent);
                let kept = state.kept | keeping.map_or(0, Issued::bit);
                state.held & !kept == 0
            }),
            Property::sometimes(
                "with its issuer offline, a version admitted in its window is taken after it",
                |_, state: &State| state.offline && state.took & Subject::V.bit() != 0,
            ),
            Property::sometimes(
                "a bundle witnessed in its window is taken after it",
                |_, state: &State| state.took & Subject::Bundle.bit() != 0,
            ),
            Property::sometimes(LOST_WITNESS_REFETCHED, |_, state: &State| {
                state.refetched_witness
            }),
            Property::sometimes(
                "an End landing between a request and its commit refuses the admission",
                |_, state: &State| state.raced_refused,
            ),
            Property::sometimes(
                "a receipt kept before a restart is fetched after it",
                |_, state: &State| state.fetched_after_restart,
            ),
        ]
    }
}

const VERSION_BY_ITS_ADMISSION: &str =
    "after its window a Server takes a version only by its own admission recorded in it";
const BUNDLE_BY_ITS_WITNESS: &str =
    "after its window a Server takes a bundle only by a witness kept in it";
const NOT_FROM_REMOVED: &str = "a Server takes no receipt from a Member removed from its roster";
const NOTHING_KEPT_OVER: &str = "an issuer keeps no receipt once it has seen the session over";
const HELD_IS_KEPT: &str = "every receipt Cloud holds is one its issuer keeps or is keeping";
const LOST_WITNESS_REFETCHED: &str = "a lost witness reply is fetched again after the window";

impl Narrated for SessionVersion {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .filter_map(|(_, action)| {
                action.map(|action| match action {
                    Action::Begin(Op::Witness) => "Cloud asks A to witness the bundle".to_owned(),
                    Action::Begin(Op::Admit { version, records }) => format!(
                        "Cloud asks A to {} version {version:?}",
                        if records { "admit" } else { "preview" }
                    ),
                    Action::Commit => "A commits the request".to_owned(),
                    Action::Restart => "A restarts".to_owned(),
                    Action::Ask(version) => {
                        format!("Cloud asks A for its admission of {version:?}")
                    }
                    Action::Deliver(issued) => format!("the reply carrying {issued:?} arrives"),
                    Action::Lose(issued) => format!("the reply carrying {issued:?} is lost"),
                    Action::End => "the session ends on A".to_owned(),
                    Action::Tick => "the window passes".to_owned(),
                    Action::Rollback => "A's clock rolls back inside the window".to_owned(),
                    Action::Offline => "A goes offline".to_owned(),
                    Action::Remove => "B's roster removes A".to_owned(),
                    Action::Present {
                        target,
                        place,
                        proof,
                    } => format!("Cloud presents {target:?} to B with {proof:?} in {place:?}"),
                })
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{breaks, check, reaches};

    #[test]
    fn receipts_stand_for_exactly_their_own_work() {
        let checker = check(SessionVersion::shipped());
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
    }

    fn broken(broken: Broken) -> SessionVersion {
        SessionVersion::new(Some(broken))
    }

    #[test]
    fn taking_any_version_after_the_window_lets_cloud_replay_one() {
        breaks(broken(Broken::AnyAfterWindow), VERSION_BY_ITS_ADMISSION);
    }

    #[test]
    fn a_receipt_for_a_preview_admits_a_version_nobody_recorded() {
        breaks(broken(Broken::ReceiptsPreview), VERSION_BY_ITS_ADMISSION);
    }

    #[test]
    fn a_step_reading_its_bundles_witness_admits_every_version_in_it() {
        breaks(
            broken(Broken::BundleWitnessStands),
            VERSION_BY_ITS_ADMISSION,
        );
    }

    #[test]
    fn an_admission_bound_to_the_bundle_admits_a_sibling() {
        breaks(broken(Broken::AnySibling), VERSION_BY_ITS_ADMISSION);
    }

    #[test]
    fn deciding_the_window_before_the_commit_keeps_a_receipt_after_end() {
        breaks(broken(Broken::StaleWindow), NOTHING_KEPT_OVER);
    }

    #[test]
    fn a_floor_lost_on_restart_reopens_the_window_to_a_rolled_back_clock() {
        breaks(broken(Broken::FloorInMemory), NOTHING_KEPT_OVER);
    }

    #[test]
    fn answering_before_keeping_hands_out_a_receipt_a_restart_forgets() {
        breaks(broken(Broken::ReplyBeforeKeep), HELD_IS_KEPT);
    }

    #[test]
    fn trusting_a_removed_issuer_takes_its_receipts() {
        breaks(broken(Broken::TrustsRemoved), NOT_FROM_REMOVED);
    }

    #[test]
    fn checking_the_window_before_the_kept_receipt_strands_a_lost_reply() {
        assert!(!reaches(broken(Broken::CheckBeforeKept), |state| {
            state.refetched_witness
        }));
    }
}
