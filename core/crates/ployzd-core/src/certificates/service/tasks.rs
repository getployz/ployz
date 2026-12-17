//! The network steps the coordinator starts and never waits on: a pull from a holder and an
//! ACME order. Each reports back with the round it started in.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::SocketAddr,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, SystemTime},
};

use ployz_core::{
    CertificatePolicy, ClusterRoute, HostnameProbe, HostnameVerdict, IngressHost, IssuanceFailure,
    Machine, MachineId, error_chain, hostname_verdict, resolve_ingress_addresses,
};
use tokio::sync::{mpsc, oneshot, watch};

use super::{
    Event, FETCH_TIMEOUT, Failing, Ordering, Outcome, RECHECK, REFUSED_FOR, Seen, UNANSWERED_FOR,
    plan::Target,
};
use crate::certificates::{
    challenge_probe_addresses,
    issuer::{self, Current, Decision, Held, Hooks, Issued, Issuer, Step, Validity},
    material::{Expect, Fingerprint, Material, MaterialError, Source, Trust},
    peer::{self, Exchange, Offer},
    verify_answers,
};

pub(super) async fn fetch(
    exchange: Exchange,
    source: Machine,
    target: Target,
    offer: Offer,
    trust: Trust,
    events: mpsc::Sender<Event>,
) {
    let fetched =
        tokio::time::timeout(FETCH_TIMEOUT, exchange.fetch(&source, &target.name, &offer))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))
            .and_then(|fetched| fetched);
    let material = fetched.map_err(|_| UNANSWERED_FOR).and_then(|bytes| {
        Material::from_transfer(
            &bytes,
            &Expect {
                host: &target.name,
                source: if offer.manual {
                    Source::Manual
                } else {
                    Source::Acme
                },
                generation: offer.generation,
                fingerprint: Some(Fingerprint(offer.fingerprint)),
            },
            &trust,
            SystemTime::now(),
        )
        .map_err(|_| REFUSED_FOR)
    });
    let material = match material {
        Ok(material) => material,
        Err(passed_over) => {
            tracing::info!(name = %target.name, from = %source.id, "could not pull an offered certificate");
            let _ = events
                .send(Event::Pulled {
                    name: target.name,
                    from: source.id,
                    fingerprint: offer.fingerprint,
                    passed_over,
                })
                .await;
            return;
        }
    };
    let (done, adopted) = oneshot::channel();
    let _ = events
        .send(Event::Adopt {
            target,
            material: Box::new(material),
            from: Some(source.id),
            done,
        })
        .await;
    let _ = adopted.await;
}

pub(super) struct Order {
    pub(super) issuer: Arc<Issuer>,
    pub(super) policy: CertificatePolicy,
    pub(super) host: IngressHost,
    pub(super) holders: BTreeSet<MachineId>,
    pub(super) seen: Seen,
    pub(super) hooks: Turn,
}

/// One issuer turn. The issuer decides, and probes the hostname through [`Run`] only once an
/// order is due.
pub(super) async fn order(order: Order) {
    let Order {
        issuer,
        policy,
        host,
        holders,
        seen,
        hooks: turn,
    } = order;
    let run = Run {
        turn,
        seen,
        probe_timeout: policy.probe_timeout(),
        route: Mutex::default(),
    };
    let stepped = issuer.attempt(&policy, &host, &holders, &run).await;
    let route = *run.route.lock().unwrap_or_else(PoisonError::into_inner);
    let (next, failing) = match stepped {
        Ok(Step::Decided {
            decision,
            held,
            failed,
        }) => (
            next(decision),
            held.map(|held| Failing {
                held,
                words: failed.map(|error| error_chain::inline(&error)),
            }),
        ),
        Ok(Step::NotWanted | Step::Adopted | Step::Abandoned) => (SystemTime::now(), None),
        // The record cannot hold this failure, so the next turn waits one backoff step.
        Err(error) => (
            SystemTime::now() + policy.backoff_base(),
            Some(Failing {
                held: Held {
                    failures: 1,
                    failure: IssuanceFailure::Authority,
                },
                words: Some(error_chain::inline(&error)),
            }),
        ),
    };
    let outcome = Outcome {
        next,
        route,
        failing,
    };
    let _ = run
        .turn
        .events
        .send(Event::Ordered {
            host,
            round: Ordering {
                target: run.turn.target.clone(),
                held: run.turn.held,
            },
            outcome,
        })
        .await;
}

fn next(decision: Decision) -> SystemTime {
    match decision {
        Decision::Order => SystemTime::now(),
        Decision::Issued { renew_due } => renew_due,
        Decision::Wait { until, .. } => until,
        Decision::NotHolder => SystemTime::now() + RECHECK,
    }
}

/// The issuer's hooks for one turn: the round's, and the probe of the hostname.
struct Run {
    turn: Turn,
    seen: Seen,
    probe_timeout: Duration,
    /// How the hostname reached this Cluster, once probed.
    route: Mutex<Option<ClusterRoute>>,
}

/// What one turn reads and reports, bound to the round it started in.
pub(super) struct Turn {
    pub(super) target: Target,
    /// What the round held when the turn started.
    pub(super) held: Option<Validity>,
    pub(super) trust: Trust,
    pub(super) ordering: watch::Receiver<BTreeMap<IngressHost, Ordering>>,
    pub(super) events: mpsc::Sender<Event>,
}

impl Turn {
    async fn answer(&self, host: &IngressHost, answer: Option<peer::Challenge>) {
        let (done, sent) = oneshot::channel();
        let event = Event::Challenge {
            host: host.clone(),
            target: self.target.clone(),
            answer,
            done,
        };
        if self.events.send(event).await.is_ok() {
            let _ = sent.await;
        }
    }
}

impl Hooks for Run {
    async fn endpoints(&self, host: &IngressHost) -> Result<Vec<SocketAddr>, issuer::Error> {
        let resolved = resolve_ingress_addresses(host, 80).await;
        let addresses: Vec<SocketAddr> =
            resolved.iter().map(|ip| SocketAddr::new(*ip, 80)).collect();
        let probe = HostnameProbe::new(Duration::from_secs(2).min(self.probe_timeout))
            .map_err(|error| issuer::Error::Hook(error.to_string()))?;
        let answers = verify_answers(&probe, host, &addresses).await;
        match hostname_verdict(&answers, &self.seen.ordering, &self.seen.cluster) {
            HostnameVerdict::ReachesCluster(route) => {
                *self.route.lock().unwrap_or_else(PoisonError::into_inner) = Some(route);
                Ok(challenge_probe_addresses(
                    &resolved,
                    &self.seen.challenge_ips,
                    route,
                ))
            }
            HostnameVerdict::Refused(refusal) => Err(issuer::Error::Refused(refusal)),
        }
    }

    async fn publish(
        &self,
        host: &IngressHost,
        challenge: &issuer::Challenge,
    ) -> Result<(), issuer::Error> {
        self.turn
            .answer(
                host,
                Some(peer::Challenge {
                    token: challenge.token().to_owned(),
                    key_authorization: challenge.key_authorization().to_owned(),
                }),
            )
            .await;
        Ok(())
    }

    async fn withdraw(&self, host: &IngressHost, _challenge: &issuer::Challenge) {
        self.turn.answer(host, None).await;
    }

    async fn current(&self, host: &IngressHost) -> Current {
        match self.turn.ordering.borrow().get(host) {
            Some(ordering) if ordering.target == self.turn.target => Current::Wanted(ordering.held),
            Some(_) | None => Current::NotWanted,
        }
    }

    async fn adopt(&self, _host: &IngressHost, issued: Issued) -> Result<(), issuer::Error> {
        let hook = |what: String| issuer::Error::Hook(what);
        let turn = &self.turn;
        let material = Material::validate(
            issued.chain.as_bytes(),
            issued.key.as_bytes(),
            &Expect {
                host: &turn.target.name,
                source: Source::Acme,
                generation: turn.target.generation,
                fingerprint: Some(Fingerprint(issued.fingerprint)),
            },
            &turn.trust,
            SystemTime::now(),
        )
        .map_err(|error: MaterialError| hook(error.to_string()))?;
        let (done, adopted) = oneshot::channel();
        turn.events
            .send(Event::Adopt {
                target: turn.target.clone(),
                material: Box::new(material),
                from: None,
                done,
            })
            .await
            .map_err(|_| hook("the certificate service stopped".to_owned()))?;
        adopted
            .await
            .map_err(|_| hook("the certificate service stopped".to_owned()))?
            .map_err(hook)
    }
}
