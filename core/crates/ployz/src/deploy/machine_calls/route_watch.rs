//! One Deploy run's reads of proxy route acks, shared by every Service waiting on them.
//!
//! A waiter asks for its Service's routes as one observer reads them: a copy's owner,
//! or the entry. Every waiter on one observer joins that observer's next round. The
//! round sends one `ReadRoutesBatch` naming each joined Service, and answers every
//! waiter from it. So calls per poll grow with the observers waited on, not the Services.
//!
//! A round is sent no sooner than [`ACK_POLL`] after the observer's previous one, and
//! never before every waiter in it joined, so each answer is a read sent after its waiter
//! asked: as fresh as the waiter's own read would have been. The waiter that opens a
//! round leads it, sending it from its own future, so nothing reads once no waiter is
//! left. A leader that is dropped before its round is answered hands the round on: the
//! waiters it led join the next round, and one of them leads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use ployz_core::{MachineId, QualifiedService, RoutesBatch, RoutesRead, RpcError};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::routes_of;
use crate::deploy::cleanup::ACK_POLL;

/// The Machine whose replicated view a read reflects; `None` is the entry.
type Observer = Option<MachineId>;

#[derive(Default)]
pub(crate) struct RouteWatch {
    observers: Mutex<BTreeMap<Observer, Rounds>>,
    changed: Notify,
}

#[derive(Default)]
struct Rounds {
    /// The round waiters join now. Its number counts up from 0.
    pending: Pending,
    /// When the next round may go out.
    next: Option<Instant>,
    /// Rounds sent and not yet answered, by number.
    sending: BTreeMap<u64, Joined>,
    /// Answered rounds whose waiters have not all taken the answer.
    answered: BTreeMap<u64, Answer>,
    /// Rounds whose leader was dropped mid-send, and the later round their waiters joined.
    moved: BTreeMap<u64, (u64, usize)>,
}

#[derive(Default)]
struct Pending {
    round: u64,
    joined: Joined,
    /// When the round goes out, once a waiter leads it.
    led: Option<Instant>,
}

impl Pending {
    /// One waiter left before the round went out. A round nobody waits on reads nothing
    /// for whoever joins it next.
    fn left(&mut self) {
        self.joined.waiters -= 1;
        if self.joined.waiters == 0 {
            self.joined.services.clear();
        }
    }
}

#[derive(Default)]
struct Joined {
    services: BTreeSet<QualifiedService>,
    waiters: usize,
}

struct Answer {
    batch: Arc<Result<RoutesBatch, RpcError>>,
    waiters: usize,
}

/// One waiter's place: the round it is in, and how far it got leading it.
struct Ticket<'w> {
    watch: &'w RouteWatch,
    observer: Observer,
    round: u64,
    leading: Leading,
    done: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Leading {
    No,
    /// Waiting for the round's start, so more waiters may join.
    Opening,
    /// The round went out with this waiter.
    Sending,
}

enum Step {
    Taken(Result<RoutesRead, RpcError>),
    Lead(Instant),
    Wait,
}

impl RouteWatch {
    fn rounds(&self) -> MutexGuard<'_, BTreeMap<Observer, Rounds>> {
        self.observers.lock().expect("route watch lock")
    }

    /// `service`'s routes as `observer` reads them, from the first round sent after this
    /// call. `send` reads the batch one round names, when this waiter leads it.
    pub(crate) async fn read<Sent>(
        &self,
        observer: Option<&MachineId>,
        service: &QualifiedService,
        send: impl Fn(BTreeSet<QualifiedService>) -> Sent,
    ) -> Result<RoutesRead, RpcError>
    where
        Sent: Future<Output = Result<RoutesBatch, RpcError>>,
    {
        let mut ticket = self.join(observer.copied(), service);
        loop {
            let changed = self.changed.notified();
            let mut changed = std::pin::pin!(changed);
            changed.as_mut().enable();
            match ticket.step(service) {
                Step::Taken(read) => return read,
                Step::Wait => changed.await,
                Step::Lead(start) => {
                    tokio::time::sleep_until(start).await;
                    // Waiters woken with this one join before the round goes out.
                    tokio::task::yield_now().await;
                    let services = ticket.send();
                    let batch = send(services).await;
                    ticket.answer(batch);
                }
            }
        }
    }

    fn join(&self, observer: Observer, service: &QualifiedService) -> Ticket<'_> {
        let mut rounds = self.rounds();
        let pending = &mut rounds.entry(observer).or_default().pending;
        pending.joined.services.insert(service.clone());
        pending.joined.waiters += 1;
        Ticket {
            watch: self,
            observer,
            round: pending.round,
            leading: Leading::No,
            done: false,
        }
    }
}

impl Ticket<'_> {
    fn step(&mut self, service: &QualifiedService) -> Step {
        let mut observers = self.watch.rounds();
        let rounds = observers
            .get_mut(&self.observer)
            .expect("a joined observer has rounds");
        loop {
            if let Some((later, waiters)) = rounds.moved.get_mut(&self.round) {
                let later = *later;
                *waiters -= 1;
                if *waiters == 0 {
                    rounds.moved.remove(&self.round);
                }
                self.round = later;
                continue;
            }
            if let Some(answer) = rounds.answered.get_mut(&self.round) {
                let read = match answer.batch.as_ref() {
                    Ok(batch) => routes_of(batch, service),
                    Err(error) => Err(error.clone()),
                };
                answer.waiters -= 1;
                if answer.waiters == 0 {
                    rounds.answered.remove(&self.round);
                }
                self.done = true;
                return Step::Taken(read);
            }
            if rounds.pending.round == self.round && rounds.pending.led.is_none() {
                let start = rounds
                    .next
                    .map_or_else(Instant::now, |next| next.max(Instant::now()));
                rounds.pending.led = Some(start);
                self.leading = Leading::Opening;
                return Step::Lead(start);
            }
            return Step::Wait;
        }
    }

    /// Close the round this waiter leads and name the Services it reads.
    fn send(&mut self) -> BTreeSet<QualifiedService> {
        let mut observers = self.watch.rounds();
        let rounds = observers
            .get_mut(&self.observer)
            .expect("a joined observer has rounds");
        let start = rounds.pending.led.expect("the leader opened the round");
        let next = rounds.pending.round + 1;
        let sent = std::mem::replace(
            &mut rounds.pending,
            Pending {
                round: next,
                ..Pending::default()
            },
        );
        rounds.next = Some(start + ACK_POLL);
        let services = sent.joined.services.clone();
        rounds.sending.insert(self.round, sent.joined);
        self.leading = Leading::Sending;
        services
    }

    fn answer(&mut self, batch: Result<RoutesBatch, RpcError>) {
        let mut observers = self.watch.rounds();
        let rounds = observers
            .get_mut(&self.observer)
            .expect("a joined observer has rounds");
        let joined = rounds
            .sending
            .remove(&self.round)
            .expect("the leader's round is out");
        rounds.answered.insert(
            self.round,
            Answer {
                batch: Arc::new(batch),
                waiters: joined.waiters,
            },
        );
        self.leading = Leading::No;
        drop(observers);
        self.watch.changed.notify_waiters();
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut observers = self.watch.rounds();
        let rounds = observers
            .get_mut(&self.observer)
            .expect("a joined observer has rounds");
        match self.leading {
            Leading::Opening => {
                rounds.pending.led = None;
                rounds.pending.left();
            }
            Leading::Sending => {
                let joined = rounds
                    .sending
                    .remove(&self.round)
                    .expect("the leader's round is out");
                let others = joined.waiters - 1;
                if others > 0 {
                    rounds.pending.joined.services.extend(joined.services);
                    rounds.pending.joined.waiters += others;
                    rounds
                        .moved
                        .insert(self.round, (rounds.pending.round, others));
                }
            }
            Leading::No => leave(rounds, self.round),
        }
        drop(observers);
        self.watch.changed.notify_waiters();
    }
}

/// Take one waiter that won't read out of `round`, wherever that round now is.
fn leave(rounds: &mut Rounds, round: u64) {
    if let Some((later, waiters)) = rounds.moved.get_mut(&round) {
        let later = *later;
        *waiters -= 1;
        if *waiters == 0 {
            rounds.moved.remove(&round);
        }
        return leave(rounds, later);
    }
    if let Some(answer) = rounds.answered.get_mut(&round) {
        answer.waiters -= 1;
        if answer.waiters == 0 {
            rounds.answered.remove(&round);
        }
    } else if let Some(joined) = rounds.sending.get_mut(&round) {
        joined.waiters -= 1;
    } else if rounds.pending.round == round {
        rounds.pending.left();
    }
}

#[cfg(test)]
#[path = "route_watch_tests.rs"]
mod tests;
