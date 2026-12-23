//! One local view for DNS and HTTP. Only the two running consumers can confirm a load.

use std::{collections::BTreeSet, io, sync::Arc, time::Duration};

use ployz_core::{
    ContainerObservation, Region, Routed, authority::Member, reach::Reach, service_containers,
};
use ployz_decide::caddy_load::{ProxyProof, RouteEvidence, confirmed};
use ployz_decide::owner::{self, Route};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::{
    certificates::service::{Admitted, Certificates},
    dns::{DnsService, Publish},
    docker::Scans,
    ingress::{Https, PublishedRoutes, Publisher},
    machine::LocalMachineRecord,
    owners::{MachinesSnapshot, ViewedMachines},
};

type Check = oneshot::Sender<PublishedRoutes>;

/// How soon a pinned leaf no handshake showed yet is asked for again.
const LEAF_RECHECK: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Routes {
    current: watch::Receiver<PublishedRoutes>,
    checks: Option<mpsc::Sender<Check>>,
}

impl Routes {
    #[must_use]
    pub fn unavailable() -> Self {
        Self {
            current: watch::channel(PublishedRoutes::default()).1,
            checks: None,
        }
    }

    #[must_use]
    pub fn watch(&self) -> watch::Receiver<PublishedRoutes> {
        self.current.clone()
    }

    #[must_use]
    pub fn available(&self) -> bool {
        self.current.has_changed().is_ok()
    }

    pub async fn read(&self, wait_ms: Option<u64>, after: Option<u64>) -> PublishedRoutes {
        if let Some(wait) = wait_ms.filter(|ms| *ms != 0) {
            let mut updates = self.watch();
            let revision = after.unwrap_or_else(|| updates.borrow().count);
            let _ = tokio::time::timeout(
                Duration::from_millis(wait.min(1000)),
                updates.wait_for(|routes| routes.count != revision),
            )
            .await;
        }
        let Some(checks) = &self.checks else {
            return self.current.borrow().clone();
        };
        let (send, receive) = oneshot::channel();
        if checks.try_send(send).is_err() {
            return PublishedRoutes::default();
        }
        tokio::time::timeout(Duration::from_secs(3), receive)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl From<watch::Receiver<PublishedRoutes>> for Routes {
    fn from(current: watch::Receiver<PublishedRoutes>) -> Self {
        Self {
            current,
            checks: None,
        }
    }
}

pub struct Serving {
    dns: DnsService,
    publisher: Publisher,
    /// What the Publisher confirmed serving, before route acks gate it.
    served: watch::Receiver<PublishedRoutes>,
    current: watch::Sender<PublishedRoutes>,
    checks: mpsc::Receiver<Check>,
    /// The certificate service, what it admits, and whether it still runs. Once it stops,
    /// the last pins keep serving.
    certificates: Option<(Certificates, watch::Receiver<Admitted>, bool)>,
}

impl Serving {
    #[must_use]
    pub fn new(dns: DnsService, publisher: Publisher) -> (Self, Routes) {
        let (send, checks) = mpsc::channel(32);
        let (current, read) = watch::channel(PublishedRoutes::default());
        (
            Self {
                dns,
                served: publisher.subscribe(),
                publisher,
                current,
                checks,
                certificates: None,
            },
            Routes {
                current: read,
                checks: Some(send),
            },
        )
    }

    /// Serve the certificates `certificates` admits, and tell it each pass what is served.
    #[must_use]
    pub fn with_certificates(mut self, certificates: Certificates) -> Self {
        let https = certificates.https();
        self.certificates = Some((certificates, https, true));
        self
    }

    /// # Errors
    /// A failed publication leaves its evidence unknown until a retry succeeds.
    pub async fn run(
        mut self,
        mut records: watch::Receiver<Arc<LocalMachineRecord>>,
        mut views: watch::Receiver<MachinesSnapshot>,
        mut scans: watch::Receiver<Scans>,
        shutdown: CancellationToken,
    ) -> io::Result<()> {
        let local = records.borrow().id();
        let mut reach = Reach::new(local);
        let mut loaded = None;
        let mut dirty = true;
        let mut pending: Option<Check> = None;
        loop {
            let record = records.borrow_and_update().clone();
            let view = views.borrow_and_update().clone();
            let inspected = scans.borrow_and_update().containers.clone();
            let mut https = self
                .certificates
                .as_mut()
                .map(|(_, https, _)| https.borrow_and_update().https.clone())
                .unwrap_or_default();
            if dirty {
                dirty = false;
                loaded = match self
                    .apply(
                        &record,
                        view.as_deref(),
                        inspected.as_deref().map(Vec::as_slice),
                        &mut https,
                        &mut reach,
                    )
                    .await
                {
                    Ok(routes) => routes,
                    Err(error) => {
                        tracing::warn!(%error, "could not publish service routes");
                        dirty = true;
                        None
                    }
                };
            }
            let (dns, http) = if let (Some(_), Some(caddies)) = (&loaded, &inspected) {
                tokio::join!(
                    self.dns.confirmed(),
                    self.publisher.recheck(&local, caddies)
                )
            } else {
                (false, ProxyProof::Unknown)
            };
            let (Ok(record_changed), Ok(view_changed), Ok(scan_changed)) = (
                records.has_changed(),
                views.has_changed(),
                scans.has_changed(),
            ) else {
                break;
            };
            let obsolete = record_changed || view_changed || scan_changed;
            dirty |= obsolete || (loaded.is_some() && http == ProxyProof::Unknown);
            let answer = loaded
                .as_ref()
                .filter(|_| confirmed(http, dns, !obsolete))
                .cloned();
            let retry = dirty || (loaded.is_some() && answer.is_none());
            let unshown = !dirty && self.unshown(&https);
            self.update(answer.unwrap_or_default());
            if let Some(reply) = pending.take() {
                let _ = reply.send(self.current.borrow().clone());
            }
            tokio::select! {
                biased;
                () = shutdown.cancelled() => break,
                update = records.changed() => { if update.is_err() {break}; dirty = true; }
                update = views.changed() => { if update.is_err() {break}; dirty = true; }
                update = scans.changed() => { if update.is_err() {break}; dirty = true; }
                // New pins or HTTP-01 answers reload Caddy. Routed copies are unchanged, so
                // an answer already confirmed stands.
                running = https_changed(self.certificates.as_mut()) => {
                    if running {
                        dirty = true;
                    } else if let Some((_, _, open)) = &mut self.certificates {
                        tracing::warn!("the certificate service stopped; serving the last certificates");
                        *open = false;
                    }
                }
                request = self.checks.recv() => {
                    let Some(request) = request else {break};
                    pending = Some(request);
                }
                () = tokio::time::sleep(Duration::from_millis(250)), if retry => {}
                () = tokio::time::sleep(LEAF_RECHECK), if unshown => { dirty = true; }
            }
        }
        Ok(())
    }

    /// Whether Caddy confirmed a load but no handshake showed some pinned leaf yet. A pass
    /// asks only for the leaves still unshown.
    fn unshown(&self, https: &Https) -> bool {
        let served = self.served.borrow();
        let Some(shown) = &served.certificates else {
            return false;
        };
        https
            .certificates
            .iter()
            .any(|(host, pinned)| shown.get(host) != Some(&pinned.fingerprint))
    }

    fn update(&self, mut next: PublishedRoutes) {
        self.current.send_if_modified(|previous| {
            next.count = previous.count;
            if *previous == next {
                return false;
            }
            next.count += 1;
            *previous = next;
            true
        });
    }

    async fn apply(
        &mut self,
        record: &LocalMachineRecord,
        view: Option<&ViewedMachines>,
        inspected: Option<&[ContainerObservation]>,
        https: &mut Https,
        reach: &mut Reach,
    ) -> io::Result<Option<PublishedRoutes>> {
        let Some(own) = record.machine() else {
            return Ok(None);
        };
        let machines = ViewedMachines::reproject(record, view);
        let mut local = own.without_join_approval();
        local.accepts_ingress &= !record.assignments().is_empty();
        let mut observations = Vec::new();
        let mut missing = BTreeSet::new();
        let mut pending = BTreeSet::new();
        let mut unmeasured = BTreeSet::new();
        let mut complete = machines
            .get(&own.id)
            .is_some_and(|machine| machine.accepts_ingress == local.accepts_ingress);
        if let Some(view) = view {
            let collisions = view.collisions(record);
            complete &= collisions.is_empty();
            for machine in &machines.observations {
                let (rows, known) = view.containers(machine);
                let here = machine.id == own.id;
                let path = if here {
                    Some(true)
                } else {
                    view.heard.service_paths.get(&machine.id).copied()
                };
                let route = owner::route(known && (!here || Some(rows) == inspected), path);
                complete &= route.confirms();
                match route {
                    Route::Current => {}
                    Route::Stale => {
                        pending.insert(machine.id);
                    }
                    Route::Unmeasured => {
                        pending.insert(machine.id);
                        unmeasured.insert(machine.id);
                    }
                    Route::Unreachable => {
                        missing.insert(machine.id);
                    }
                }
                observations.extend(
                    rows.iter()
                        .filter(|row| !collisions.contains(&row.container_id))
                        .cloned(),
                );
            }
            // Only owner reports name hostnames. Without them the held pins stay.
            if let Some((certificates, ..)) = &self.certificates {
                certificates.observe(&machines.observations, &observations);
            }
        } else {
            pending.extend(machines.observations.iter().map(|m| m.id));
            complete = false;
        }
        complete &= machines
            .incomplete_ids
            .iter()
            .all(|id| missing.contains(id));
        reach.bind(record.assignments().iter().map(Member::from));
        reach.update_down(missing);
        reach.update_unmeasured(unmeasured);
        let containers = service_containers(observations.iter().cloned());
        let pass = reach.pass(&containers, &BTreeSet::new(), &pending);
        let regions = machines
            .observations
            .iter()
            .map(|m| (m.id, Region::of(m)))
            .collect();
        let dns = self.dns.publish(
            record,
            &observations,
            &pass,
            record.cluster_name(),
            &pending,
        );
        if matches!(dns, Ok(Publish::WaitingForOwner)) {
            return Ok(None);
        }
        if let Some((certificates, admitted, true)) = &mut self.certificates {
            *https = certificates.answer(admitted).await;
        }
        let mut routes = self
            .publisher
            .apply(
                &local,
                &pass,
                &regions,
                inspected.unwrap_or_default(),
                https,
            )
            .await?;
        dns?;
        reach.keep(pass.routes);
        if !complete || routes.addresses.is_none() {
            return Ok(None);
        }
        if !local.accepts_ingress {
            let answers = pass.reachable.into_iter().map(|(service, copies)| {
                let listed = copies
                    .into_iter()
                    .map(|copy| (copy.as_observation().container_id, Routed::DnsOnly))
                    .collect();
                (service, listed)
            });
            routes.evidence = RouteEvidence::Bounded(answers.collect());
        }
        Ok(Some(routes))
    }
}

/// Whether the certificate service sent new pins, or `false` once it stopped.
async fn https_changed(
    certificates: Option<&mut (Certificates, watch::Receiver<Admitted>, bool)>,
) -> bool {
    match certificates {
        Some((_, https, true)) => https.changed().await.is_ok(),
        _ => std::future::pending().await,
    }
}
