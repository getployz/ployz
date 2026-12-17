//! One certificate transfer between a source and a recipient through policy writes
//! that reach each end late or never, role and binding changes, restarts, interrupted
//! sends, expiry and hints too large to publish, against
//! `ployz_decide::certificate_transfer`.
//!
//! Two independent writers pin different manual certificates at the same revision. A
//! clear replaces the source's pin and waits at an end that lacks it. Bounds: three
//! writes, two trust changes, one restart, three publications, two adoptions.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ployz_decide::certificate_transfer::{
    Facts, Offer, Policy, agrees, chosen, transfer, usable, withhold,
};
use stateright::{Model, Property};

use crate::harness::Variant;

const X: u8 = 1;
const Y: u8 = 2;
const ACME: u8 = 10;
const NOW: [u64; 2] = [1_000, 2_000];
const SHORT: i64 = 1_500;
const LONG: i64 = 3_000;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Write {
    /// Pins `X` at revision 1, written at the source.
    PinX,
    /// Pins `Y` at revision 1, written at the recipient without seeing `PinX`.
    PinY,
    /// Replaces `PinX` at revision 2.
    Clear,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct End {
    x: bool,
    y: bool,
    clear: bool,
    distrusted: bool,
}

impl End {
    fn holds(self, write: Write) -> bool {
        match write {
            Write::PinX => self.x,
            Write::PinY => self.y,
            Write::Clear => self.clear,
        }
    }

    fn hold(&mut self, write: Write) {
        match write {
            Write::PinX => self.x = true,
            Write::PinY => self.y = true,
            Write::Clear => self.clear = true,
        }
    }

    /// The policy this end resolves: two heads conflict.
    fn policy(self) -> Option<Policy> {
        let pin = |fingerprint| Some([fingerprint; 32]);
        match (self.x, self.y, self.clear) {
            (true, true, _) => None,
            (true, false, true) => Some(Policy {
                revision: 2,
                manual: None,
            }),
            (true, false, false) => Some(Policy {
                revision: 1,
                manual: pin(X),
            }),
            (false, true, _) => Some(Policy {
                revision: 1,
                manual: pin(Y),
            }),
            (false, false, _) => Some(Policy {
                revision: 0,
                manual: None,
            }),
        }
    }

    fn facts(self) -> Facts {
        Facts {
            bound: !self.distrusted,
            roles: !self.distrusted,
            wanted: true,
            policy: self.policy(),
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Flight {
    Idle,
    Asked(Offer),
    /// Only when the source checks before it picks.
    Checked(Offer),
    Sent(Offer, u8),
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    ends: [End; 2],
    clock: usize,
    published: Option<(Offer, u8)>,
    challenge: bool,
    hints: BTreeMap<u8, Offer>,
    challenges: BTreeMap<u8, u8>,
    flight: Flight,
    writes: u8,
    changes: u8,
    publications: u8,
    restarted: bool,
    adopted: Vec<Offer>,
    defeated: bool,
    unfaithful: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Write(Write),
    Deliver(usize, Write),
    Distrust(usize, bool),
    Tick,
    Publish {
        short: bool,
        fits: bool,
        challenge: bool,
    },
    Withdraw,
    Ask,
    Serve,
    Pick,
    Cut,
    Adopt,
    Interrupt,
    Restart(usize),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    RevisionOnly,
    IgnoreExpiry,
    CheckThenPick,
    NoFinalCheck,
    KeepHints,
}

const SOURCE: usize = 0;
const RECIPIENT: usize = 1;
const FAITHFUL: &str = "a recipient adopts only its own current policy's certificate, unexpired, from a trusted source";
const NO_STALE_CHALLENGE: &str = "a withdrawn challenge never stays in the hints";

fn now(clock: usize) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(*NOW.get(clock).expect("a time"))
}

/// What the recipient may keep, stated from the facts rather than the decision.
fn faithful(end: End, offer: &Offer, bundle: u8, clock: usize) -> bool {
    let Some(policy) = end.policy() else {
        return false;
    };
    let fingerprint = policy
        .manual
        .unwrap_or([ACME + u8::try_from(policy.revision).expect("small"); 32]);
    !end.distrusted
        && policy.revision == offer.generation
        && offer.manual == policy.manual.is_some()
        && offer.fingerprint == fingerprint
        && [bundle; 32] == fingerprint
        && i64::try_from(*NOW.get(clock).expect("a time")).expect("small") < offer.expires
}

#[derive(Clone, Copy, Debug)]
struct CertificateTransfer {
    variant: Variant<Mutation>,
}

impl CertificateTransfer {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn allows(self, end: End, offer: &Offer, clock: usize) -> bool {
        let facts = end.facts();
        let at = now(clock);
        let trusted = facts.bound && facts.roles && facts.wanted;
        if self.has(Mutation::RevisionOnly) {
            trusted
                && facts.policy.is_some_and(|p| p.revision == offer.generation)
                && usable(offer, at)
        } else if self.has(Mutation::IgnoreExpiry) {
            trusted && agrees(facts.policy, offer)
        } else {
            transfer(&facts, offer, at)
        }
    }

    fn serves(self, state: &State, offer: &Offer) -> Option<u8> {
        let source = *state.ends.get(SOURCE).expect("the source");
        if self.has(Mutation::RevisionOnly) || self.has(Mutation::IgnoreExpiry) {
            return state
                .published
                .as_ref()
                .filter(|(current, _)| current == offer && self.allows(source, offer, state.clock))
                .map(|(_, bundle)| *bundle);
        }
        chosen(
            &source.facts(),
            state.published.as_ref(),
            offer,
            now(state.clock),
        )
        .copied()
    }

    /// The source's offer for its own policy, if it resolves one.
    fn offer(state: &State, short: bool) -> Option<(Offer, u8)> {
        let policy = state.ends.get(SOURCE).expect("the source").policy()?;
        let fingerprint = policy
            .manual
            .unwrap_or([ACME + u8::try_from(policy.revision).ok()?; 32]);
        let offer = Offer {
            generation: policy.revision,
            fingerprint,
            manual: policy.manual.is_some(),
            expires: if short { SHORT } else { LONG },
        };
        Some((offer, fingerprint[0]))
    }
}

impl Model for CertificateTransfer {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            ends: [End::default(); 2],
            clock: 0,
            published: None,
            challenge: false,
            hints: BTreeMap::new(),
            challenges: BTreeMap::new(),
            flight: Flight::Idle,
            writes: 0,
            changes: 0,
            publications: 0,
            restarted: false,
            adopted: Vec::new(),
            defeated: false,
            unfaithful: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.adopted.len() >= 2 || state.unfaithful {
            return;
        }
        let [source, recipient] = state.ends;
        if state.writes < 3 {
            if !source.x {
                actions.push(Action::Write(Write::PinX));
            }
            if !recipient.y && !recipient.x {
                actions.push(Action::Write(Write::PinY));
            }
            if source.x && !source.y && !source.clear {
                actions.push(Action::Write(Write::Clear));
            }
        }
        for (to, from) in [(SOURCE, recipient), (RECIPIENT, source)] {
            let end = *state.ends.get(to).expect("an end");
            for write in [Write::PinX, Write::PinY, Write::Clear] {
                // A clear waits where its origin is missing.
                if from.holds(write) && !end.holds(write) && (write != Write::Clear || end.x) {
                    actions.push(Action::Deliver(to, write));
                }
            }
            if state.changes < 2 {
                actions.push(Action::Distrust(to, !end.distrusted));
            }
        }
        if state.clock + 1 < NOW.len() {
            actions.push(Action::Tick);
        }
        if state.publications < 3 {
            for short in [false, true] {
                for fits in [false, true] {
                    for challenge in [false, true] {
                        actions.push(Action::Publish {
                            short,
                            fits,
                            challenge,
                        });
                    }
                }
            }
        }
        if state.published.is_some() {
            actions.push(Action::Withdraw);
        }
        match state.flight {
            Flight::Idle if !state.hints.is_empty() => actions.push(Action::Ask),
            Flight::Idle => {}
            Flight::Asked(_) => actions.push(Action::Serve),
            Flight::Checked(_) => actions.push(Action::Pick),
            Flight::Sent(..) => actions.push(Action::Adopt),
        }
        if state.flight != Flight::Idle {
            actions.extend([Action::Cut, Action::Interrupt]);
        }
        if !state.restarted {
            actions.extend([Action::Restart(SOURCE), Action::Restart(RECIPIENT)]);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Write(write) => {
                let at = if write == Write::PinY {
                    RECIPIENT
                } else {
                    SOURCE
                };
                state.ends.get_mut(at)?.hold(write);
                state.writes += 1;
            }
            Action::Deliver(to, write) => state.ends.get_mut(to)?.hold(write),
            Action::Distrust(at, distrusted) => {
                state.ends.get_mut(at)?.distrusted = distrusted;
                state.changes += 1;
            }
            Action::Tick => state.clock += 1,
            Action::Publish {
                short,
                fits,
                challenge,
            } => {
                state.publications += 1;
                state.challenge = challenge;
                let next = Self::offer(&state, short);
                let offers: BTreeMap<u8, Offer> =
                    next.iter().map(|(offer, _)| (0, offer.clone())).collect();
                let challenges: BTreeMap<u8, u8> =
                    challenge.then_some((0, 0)).into_iter().collect();
                if fits {
                    state.published = next;
                    state.hints = offers;
                    state.challenges = challenges;
                } else {
                    state.published = None;
                    if !self.has(Mutation::KeepHints) {
                        withhold(&mut state.hints, &offers);
                        withhold(&mut state.challenges, &challenges);
                    }
                }
            }
            Action::Withdraw => {
                state.published = None;
                state.hints.clear();
            }
            Action::Ask => {
                let offer = state.hints.get(&0)?.clone();
                let recipient = *state.ends.get(RECIPIENT)?;
                if self.allows(recipient, &offer, state.clock) {
                    state.flight = Flight::Asked(offer);
                } else if !recipient.distrusted && recipient.policy().is_some() {
                    state.defeated = true;
                }
            }
            Action::Serve => {
                let Flight::Asked(offer) = state.flight.clone() else {
                    return None;
                };
                state.flight = if self.has(Mutation::CheckThenPick) {
                    let source = *state.ends.get(SOURCE)?;
                    let current = state.published.as_ref().is_some_and(|(c, _)| *c == offer);
                    if current && self.allows(source, &offer, state.clock) {
                        Flight::Checked(offer)
                    } else {
                        Flight::Idle
                    }
                } else {
                    self.serves(&state, &offer)
                        .map_or(Flight::Idle, |bundle| Flight::Sent(offer, bundle))
                };
            }
            Action::Pick => {
                let Flight::Checked(offer) = state.flight.clone() else {
                    return None;
                };
                state.flight = state
                    .published
                    .as_ref()
                    .map_or(Flight::Idle, |(_, bundle)| Flight::Sent(offer, *bundle));
            }
            Action::Cut => {
                let recipient = *state.ends.get(RECIPIENT)?;
                let held = match &state.flight {
                    Flight::Idle => return None,
                    Flight::Asked(offer) | Flight::Checked(offer) => {
                        self.allows(recipient, offer, state.clock)
                    }
                    Flight::Sent(offer, bundle) => {
                        self.allows(recipient, offer, state.clock)
                            && (self.has(Mutation::CheckThenPick)
                                || self.serves(&state, offer) == Some(*bundle))
                    }
                };
                if held {
                    return None;
                }
                state.flight = Flight::Idle;
            }
            Action::Adopt => {
                let Flight::Sent(offer, bundle) = state.flight.clone() else {
                    return None;
                };
                state.flight = Flight::Idle;
                let recipient = *state.ends.get(RECIPIENT)?;
                if self.has(Mutation::NoFinalCheck) || self.allows(recipient, &offer, state.clock) {
                    if !faithful(recipient, &offer, bundle, state.clock) {
                        state.unfaithful = true;
                    }
                    state.adopted.push(offer);
                }
            }
            Action::Interrupt => state.flight = Flight::Idle,
            Action::Restart(at) => {
                state.restarted = true;
                state.flight = Flight::Idle;
                if at == SOURCE {
                    state.published = None;
                    state.hints.clear();
                    state.challenges.clear();
                    state.challenge = false;
                }
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(FAITHFUL, |_, state: &State| !state.unfaithful),
            Property::always(NO_STALE_CHALLENGE, |_, state: &State| {
                state.challenge || state.challenges.is_empty()
            }),
            Property::sometimes(
                "a pinned manual certificate is adopted",
                |_, state: &State| state.adopted.iter().any(|offer| offer.manual),
            ),
            Property::sometimes(
                "the recipient's own policy refuses an offer it was handed",
                |_, state: &State| state.defeated,
            ),
            Property::sometimes(
                "a certificate is adopted after a restart",
                |_, state: &State| state.restarted && !state.adopted.is_empty(),
            ),
        ]
    }
}

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), |action| format!("{action:?}"));
        led_by = *action;
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    source={:?} recipient={:?} t={} published={:?} hints={:?} challenges={:?} flight={:?} adopted={}",
            state.ends[SOURCE].policy(),
            state.ends[RECIPIENT].policy(),
            NOW.get(state.clock).expect("a time"),
            state.published,
            state.hints,
            state.challenges,
            state.flight,
            state.adopted.len(),
        );
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for CertificateTransfer {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn mutated(mutation: Mutation) -> CertificateTransfer {
        CertificateTransfer {
            variant: Variant::Proposed(mutation),
        }
    }

    #[test]
    fn a_transfer_carries_only_the_recipients_current_certificate() {
        let checker = check(CertificateTransfer {
            variant: Variant::Shipped,
        });
        println!(
            "as shipped: {} states, depth {}",
            checker.unique_state_count(),
            checker.max_depth()
        );
        checker.assert_properties();
    }

    #[test]
    fn a_revision_alone_lets_another_writers_pin_through() {
        breaks(mutated(Mutation::RevisionOnly), FAITHFUL);
    }

    #[test]
    fn an_expired_offer_is_refused() {
        breaks(mutated(Mutation::IgnoreExpiry), FAITHFUL);
    }

    #[test]
    fn the_source_picks_the_bundle_it_checked() {
        breaks(mutated(Mutation::CheckThenPick), FAITHFUL);
    }

    #[test]
    fn the_recipient_checks_again_before_it_keeps_the_bytes() {
        breaks(mutated(Mutation::NoFinalCheck), FAITHFUL);
    }

    #[test]
    fn oversized_hints_drop_a_withdrawn_challenge() {
        breaks(mutated(Mutation::KeepHints), NO_STALE_CHALLENGE);
    }
}
