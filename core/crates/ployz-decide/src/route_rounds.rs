//! The rounds one Deploy run reads live routes in, for one observer.
//!
//! `RouteWatch` in `ployz`'s deploy/machine_calls/route_watch.rs keeps one [`Rounds`] per
//! observer behind a lock and does the waiting and the reads; every decision about who
//! reads, when, for which Services, and who takes which answer is here. The verify model
//! for the watcher calls these same functions.
//!
//! A waiter [`Rounds::join`]s the round open now and gets a [`Ticket`]. Each time it wakes
//! it calls [`Rounds::step`]: it takes its round's answer, leads the round when nobody
//! does and no earlier round is out, or waits. A leader sleeps until the round's start,
//! then [`Rounds::send`]s it, which closes it to joiners and opens the next, and
//! [`Rounds::answer`]s it with the read.
//! A waiter that stops waiting before it took an answer calls [`Rounds::leave`]; a leader
//! that leaves mid-send hands its round's other waiters to the round open now.
//!
//! `S` names a Service, `A` is one read's answer, and `T` is a point in time the caller
//! passes; nothing here reads a clock.

use std::collections::{BTreeMap, BTreeSet};

/// One observer's rounds. Its rounds number up from 0.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Rounds<S, A, T> {
    /// The round waiters join now.
    pending: Pending<S, T>,
    /// When the next round may go out.
    next: Option<T>,
    /// Rounds sent and not yet answered, by number.
    sending: BTreeMap<u64, Joined<S>>,
    /// Answered rounds whose waiters have not all taken the answer.
    answered: BTreeMap<u64, Answer<A>>,
    /// Rounds whose leader left mid-send, and the later round their waiters joined.
    moved: BTreeMap<u64, (u64, usize)>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Pending<S, T> {
    round: u64,
    joined: Joined<S>,
    /// When the round goes out, once a waiter leads it.
    led: Option<T>,
}

impl<S, T> Pending<S, T> {
    /// One waiter left before the round went out. A round nobody waits on reads nothing
    /// for whoever joins it next.
    fn left(&mut self) {
        self.joined.waiters -= 1;
        if self.joined.waiters == 0 {
            self.joined.services.clear();
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Joined<S> {
    services: BTreeSet<S>,
    waiters: usize,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Answer<A> {
    answer: A,
    waiters: usize,
}

/// One waiter's place: the round it is in, and how far it got leading it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Ticket {
    round: u64,
    leading: Leading,
    done: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Leading {
    No,
    /// Waiting for the round's start, so more waiters may join.
    Opening,
    /// The round went out with this waiter.
    Sending,
}

/// What a waiter does next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Step<A, T> {
    /// Its round's answer. The ticket is spent.
    Taken(A),
    /// It leads its round: sleep until this time, then [`Rounds::send`].
    Lead(T),
    /// Another waiter leads its round; wake when the rounds change.
    Wait,
}

impl<S, A, T> Default for Rounds<S, A, T> {
    fn default() -> Self {
        Self {
            pending: Pending {
                round: 0,
                joined: Joined {
                    services: BTreeSet::new(),
                    waiters: 0,
                },
                led: None,
            },
            next: None,
            sending: BTreeMap::new(),
            answered: BTreeMap::new(),
            moved: BTreeMap::new(),
        }
    }
}

impl<S: Ord + Clone, A: Clone, T: Copy + Ord> Rounds<S, A, T> {
    /// Join the round open now to read `service`.
    pub fn join(&mut self, service: S) -> Ticket {
        self.pending.joined.services.insert(service);
        self.pending.joined.waiters += 1;
        Ticket {
            round: self.pending.round,
            leading: Leading::No,
            done: false,
        }
    }

    /// What the waiter holding `ticket` does next, at `now`. Nobody leads the round open
    /// now while an earlier round is out, so an observer has at most one read out.
    pub fn step(&mut self, ticket: &mut Ticket, now: T) -> Step<A, T> {
        self.step_leading(ticket, now, true)
    }

    /// [`Self::step`], except that a waiter leads the round open now while an earlier
    /// round is still out.
    #[cfg(feature = "verify-mutations")]
    pub fn step_beside_out(&mut self, ticket: &mut Ticket, now: T) -> Step<A, T> {
        self.step_leading(ticket, now, false)
    }

    fn step_leading(&mut self, ticket: &mut Ticket, now: T, one_out: bool) -> Step<A, T> {
        while let Some((later, waiters)) = self.moved.get_mut(&ticket.round) {
            let later = *later;
            *waiters -= 1;
            if *waiters == 0 {
                self.moved.remove(&ticket.round);
            }
            ticket.round = later;
        }
        if let Some(answer) = self.answered.get_mut(&ticket.round) {
            let taken = answer.answer.clone();
            answer.waiters -= 1;
            if answer.waiters == 0 {
                self.answered.remove(&ticket.round);
            }
            ticket.done = true;
            return Step::Taken(taken);
        }
        if self.pending.round == ticket.round
            && self.pending.led.is_none()
            && (!one_out || self.sending.is_empty())
        {
            let start = self.next.map_or(now, |next| next.max(now));
            self.pending.led = Some(start);
            ticket.leading = Leading::Opening;
            return Step::Lead(start);
        }
        Step::Wait
    }

    /// Close the round `ticket` leads and name the Services it reads. The next round may go
    /// out at `next`, which the caller derives from the start [`Step::Lead`] gave.
    ///
    /// # Panics
    ///
    /// When `ticket` does not lead the round open now.
    pub fn send(&mut self, ticket: &mut Ticket, next: T) -> BTreeSet<S> {
        assert!(
            ticket.leading == Leading::Opening && self.pending.round == ticket.round,
            "only the round's leader sends it"
        );
        let round = self.pending.round + 1;
        let sent = std::mem::replace(
            &mut self.pending,
            Pending {
                round,
                joined: Joined {
                    services: BTreeSet::new(),
                    waiters: 0,
                },
                led: None,
            },
        );
        self.next = Some(next);
        let services = sent.joined.services.clone();
        self.sending.insert(ticket.round, sent.joined);
        ticket.leading = Leading::Sending;
        services
    }

    /// Answer the round `ticket` sent with `answer`, for every waiter in it.
    ///
    /// # Panics
    ///
    /// When `ticket`'s round is not out.
    pub fn answer(&mut self, ticket: &mut Ticket, answer: A) {
        let joined = self
            .sending
            .remove(&ticket.round)
            .expect("the leader's round is out");
        self.answered.insert(
            ticket.round,
            Answer {
                answer,
                waiters: joined.waiters,
            },
        );
        ticket.leading = Leading::No;
    }

    /// The waiter holding `ticket` stops waiting. A spent ticket leaves nothing.
    pub fn leave(&mut self, ticket: Ticket) {
        if ticket.done {
            return;
        }
        match ticket.leading {
            Leading::Opening => {
                self.pending.led = None;
                self.pending.left();
            }
            Leading::Sending => {
                let joined = self
                    .sending
                    .remove(&ticket.round)
                    .expect("the leader's round is out");
                let others = joined.waiters - 1;
                if others > 0 {
                    self.pending.joined.services.extend(joined.services);
                    self.pending.joined.waiters += others;
                    self.moved
                        .insert(ticket.round, (self.pending.round, others));
                }
            }
            Leading::No => self.leave_round(ticket.round),
        }
    }

    /// Take one waiter that won't read out of `round`, wherever that round now is.
    fn leave_round(&mut self, mut round: u64) {
        while let Some((later, waiters)) = self.moved.get_mut(&round) {
            let later = *later;
            *waiters -= 1;
            if *waiters == 0 {
                self.moved.remove(&round);
            }
            round = later;
        }
        if let Some(answer) = self.answered.get_mut(&round) {
            answer.waiters -= 1;
            if answer.waiters == 0 {
                self.answered.remove(&round);
            }
        } else if let Some(joined) = self.sending.get_mut(&round) {
            joined.waiters -= 1;
        } else if self.pending.round == round {
            self.pending.left();
        }
    }
}
