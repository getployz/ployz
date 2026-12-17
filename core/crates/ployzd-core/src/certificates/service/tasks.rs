//! The network steps the coordinator starts and never waits on: a pull from a holder and an
//! ACME order. Each reports back with the round it started in.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, SystemTime},
};

use ployz_core::{
    CertificatePolicy, HostnameProbe, HostnameVerdict, IngressHost, Machine, MachineId,
    hostname_verdict, refusal_reason, resolve_ingress_addresses,
};
use tokio::sync::{mpsc, oneshot, watch};

use super::{Event, FETCH_TIMEOUT, Ordering, Outcome, RECHECK, Seen, plan::Target};
use crate::certificates::{
    challenge_probe_addresses,
    issuer::{self, Attempts, Current, Decision, Facts, Hooks, Issued, Issuer, Step},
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
    let material = fetched.ok().and_then(|bytes| {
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
        .ok()
    });
    let Some(material) = material else {
        tracing::info!(name = %target.name, from = %source.id, "could not pull an offered certificate");
        let _ = events
            .send(Event::Pulled {
                name: target.name,
                from: source.id,
                fingerprint: offer.fingerprint,
                failed: true,
            })
            .await;
        return;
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

/// Decide first from the issuer's own record, probe the hostname only when an order is due,
/// then let the issuer order. The issuer decides again from fresh facts before ordering.
pub(super) async fn order(order: Order) {
    let Order {
        issuer,
        policy,
        host,
        holders,
        seen,
        hooks,
    } = order;
    let events = hooks.events.clone();
    let outcome = attempt(&issuer, &policy, &host, &holders, &seen, &hooks).await;
    let _ = events
        .send(Event::Ordered {
            host,
            target: hooks.target.clone(),
            outcome,
        })
        .await;
}

async fn attempt(
    issuer: &Issuer,
    policy: &CertificatePolicy,
    host: &IngressHost,
    holders: &BTreeSet<MachineId>,
    seen: &Seen,
    hooks: &Turn,
) -> Outcome {
    let Current::Wanted(held) = hooks.current(host).await else {
        return Outcome::Next(SystemTime::now() + RECHECK, None);
    };
    let now = SystemTime::now();
    let decision = match Attempts::load(&issuer.dir.join("attempts"), host) {
        Ok(attempts) => issuer::decide(&Facts {
            host,
            holders,
            me: &issuer.me,
            held,
            attempts: &attempts,
            now,
            policy,
        }),
        Err(error) => return Outcome::Failed(format!("could not read the order record: {error}")),
    };
    if let Some(next) = next(decision) {
        return Outcome::Next(next, None);
    }
    let resolved = resolve_ingress_addresses(host, 80).await;
    let addresses: Vec<SocketAddr> = resolved.iter().map(|ip| SocketAddr::new(*ip, 80)).collect();
    let probe = match HostnameProbe::new(Duration::from_secs(2).min(policy.probe_timeout())) {
        Ok(probe) => probe,
        Err(error) => return Outcome::Failed(error.to_string()),
    };
    let answers = verify_answers(&probe, host, &addresses).await;
    let route = match hostname_verdict(&answers, &seen.ordering, &seen.cluster) {
        HostnameVerdict::ReachesCluster(route) => route,
        HostnameVerdict::Refused(refusal) => {
            return Outcome::Refused {
                kind: ployz_core::IssuanceFailure::Refused(refusal).into(),
                reason: refusal_reason(host, refusal, &seen.cluster),
            };
        }
    };
    let endpoints = challenge_probe_addresses(&resolved, &seen.challenge_ips, route);
    match issuer
        .attempt(policy, host, holders, &endpoints, hooks)
        .await
    {
        Ok(Step::Decided(decision)) => Outcome::Next(next(decision).unwrap_or(now), Some(route)),
        Ok(Step::NotWanted | Step::Adopted { .. } | Step::Abandoned) => {
            Outcome::Next(SystemTime::now(), Some(route))
        }
        Err(error) => Outcome::Failed(ployz_core::error_chain::inline(&error)),
    }
}

fn next(decision: Decision) -> Option<SystemTime> {
    match decision {
        Decision::Order => None,
        Decision::Issued { renew_due } => Some(renew_due),
        Decision::Wait { until, .. } => Some(until),
        Decision::NotHolder => Some(SystemTime::now() + RECHECK),
    }
}

/// The issuer's hooks for one order, bound to the round it started in.
pub(super) struct Turn {
    pub(super) target: Target,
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

impl Hooks for Turn {
    async fn publish(
        &self,
        host: &IngressHost,
        challenge: &issuer::Challenge,
    ) -> Result<(), issuer::Error> {
        self.answer(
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
        self.answer(host, None).await;
    }

    async fn current(&self, host: &IngressHost) -> Current {
        match self.ordering.borrow().get(host) {
            Some(ordering) if ordering.target == self.target => Current::Wanted(ordering.held),
            Some(_) | None => Current::NotWanted,
        }
    }

    async fn adopt(&self, _host: &IngressHost, issued: Issued) -> Result<(), issuer::Error> {
        let hook = |what: String| issuer::Error::Hook(what);
        let material = Material::validate(
            issued.chain.as_bytes(),
            issued.key.as_bytes(),
            &Expect {
                host: &self.target.name,
                source: Source::Acme,
                generation: self.target.generation,
                fingerprint: Some(Fingerprint(issued.fingerprint)),
            },
            &self.trust,
            SystemTime::now(),
        )
        .map_err(|error: MaterialError| hook(error.to_string()))?;
        let (done, adopted) = oneshot::channel();
        self.events
            .send(Event::Adopt {
                target: self.target.clone(),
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
