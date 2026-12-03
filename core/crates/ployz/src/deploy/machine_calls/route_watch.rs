//! One Deploy run's reads of proxy route acks, shared by every Service waiting on them.
//!
//! A waiter asks for its Service's routes as one observer reads them: a copy's owner,
//! or the entry. Every waiter on one observer joins that observer's next round. The
//! round sends one `ReadRoutesBatch` naming each joined Service, and answers every
//! waiter from it. So calls per poll grow with the observers waited on, not the Services.
//!
//! A round is sent no sooner than [`ACK_POLL`] after the observer's previous one, never
//! while that one is still out, and never before every waiter in it joined, so each answer is a read sent after its waiter
//! asked: as fresh as the waiter's own read would have been. The waiter that opens a
//! round leads it, sending it from its own future, so nothing reads once no waiter is
//! left. A leader that is dropped before its round is answered hands the round on: the
//! waiters it led join the next round, and one of them leads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use ployz_core::{MachineId, QualifiedService, RoutesBatch, RoutesRead, RpcError};
use ployz_decide::route_rounds::{Rounds, Step, Ticket};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::routes_of;
use crate::deploy::cleanup::ACK_POLL;

/// The Machine whose replicated view a read reflects; `None` is the entry.
type Observer = Option<MachineId>;

type Batch = Arc<Result<RoutesBatch, RpcError>>;

#[derive(Default)]
pub(crate) struct RouteWatch {
    observers: Mutex<BTreeMap<Observer, Rounds<QualifiedService, Batch, Instant>>>,
    changed: Notify,
}

/// One waiter's place in its observer's rounds, left when dropped before it took an answer.
struct Place<'w> {
    watch: &'w RouteWatch,
    observer: Observer,
    ticket: Ticket,
}

impl RouteWatch {
    fn rounds(
        &self,
    ) -> MutexGuard<'_, BTreeMap<Observer, Rounds<QualifiedService, Batch, Instant>>> {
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
        let observer = observer.copied();
        let ticket = self
            .rounds()
            .entry(observer)
            .or_default()
            .join(service.clone());
        let mut place = Place {
            watch: self,
            observer,
            ticket,
        };
        loop {
            let changed = self.changed.notified();
            let mut changed = std::pin::pin!(changed);
            changed.as_mut().enable();
            let step = place.with(|rounds, ticket| rounds.step(ticket, Instant::now()));
            match step {
                Step::Taken(batch) => {
                    return match batch.as_ref() {
                        Ok(batch) => routes_of(batch, service),
                        Err(error) => Err(error.clone()),
                    };
                }
                Step::Wait => changed.await,
                Step::Lead(start) => {
                    tokio::time::sleep_until(start).await;
                    // Waiters woken with this one join before the round goes out.
                    tokio::task::yield_now().await;
                    let services =
                        place.with(|rounds, ticket| rounds.send(ticket, start + ACK_POLL));
                    let batch = send(services).await;
                    place.with(|rounds, ticket| rounds.answer(ticket, Arc::new(batch)));
                    self.changed.notify_waiters();
                }
            }
        }
    }
}

impl Place<'_> {
    fn with<R>(
        &mut self,
        decide: impl FnOnce(&mut Rounds<QualifiedService, Batch, Instant>, &mut Ticket) -> R,
    ) -> R {
        let mut observers = self.watch.rounds();
        let rounds = observers
            .get_mut(&self.observer)
            .expect("a joined observer has rounds");
        decide(rounds, &mut self.ticket)
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let ticket = self.ticket;
        self.with(|rounds, _| rounds.leave(ticket));
        self.watch.changed.notify_waiters();
    }
}

#[cfg(test)]
#[path = "route_watch_tests.rs"]
mod tests;
