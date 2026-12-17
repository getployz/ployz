//! The one certificate coordinator on a Machine. It decides, from the signed policy and the
//! hostnames Serving admits, which pair Caddy serves for each HTTPS hostname, which HTTP-01
//! answers it serves, what it offers holders, what it pulls from them and when it orders.
//!
//! Every network step (an ACME order, a probe, a pull) runs as its own task. The coordinator
//! never waits on one: a lost role, a clear or a new round drops pins, answers and offers at
//! once and aborts the task, and whatever the task returns later is checked against the round
//! it started in before anything is kept.

mod index;
mod plan;
mod status;
mod tasks;

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::IpAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};

use ployz_core::{
    CertificateFailureKind, CertificateHost, CertificateMaterialChange,
    CertificateMaterialPublished, CertificateObservation, CertificatePolicy, ClusterRoute,
    ContainerObservation, HttpProtocol, IngressHost, Machine, MachineId,
    PublishCertificateMaterialRequest, issuance_backoff, published_hostnames,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use self::{
    index::Index,
    plan::{Digest, Kept, Round, Target},
    status::Evidence,
    tasks::{Order, Turn, fetch, order},
};
use crate::{
    certificates::{
        door_standing, ingress_challenge_ips,
        issuer::{self, Issuer, Validity},
        material::{Expect, Fingerprint, Installed, Installs, Material, Source, Trust},
        ordering_machines,
        peer::{self, Exchange, Offer, Public},
    },
    ingress::{Http01, Https, Pinned, PublishedRoutes},
    machine::{Declared, LocalMachine, LocalMachineError, LocalMachineRecord, SettingConflict},
    owners::MachinesSnapshot,
};

/// Path to PEM roots an operator or a lab trusts beyond the public ones, for its own
/// certificates and its ACME directory. Unset trusts only the public roots.
pub const ROOTS_ENV: &str = "PLOYZ_ACME_ROOTS";

/// Longest a pull from one holder may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a holder whose offer failed is passed over.
const REFUSED_FOR: Duration = Duration::from_secs(60);
/// The next look when nothing else names a time.
const RECHECK: Duration = Duration::from_secs(60 * 60);
/// How often an index that cannot be read is read again.
const INDEX_RETRY: Duration = Duration::from_secs(60);

/// `PLOYZ_ACME_DIRECTORY`: empty turns ACME off, unset uses Let's Encrypt production.
#[must_use]
pub fn directory_url() -> Option<String> {
    issuer::directory_from_env(std::env::var(issuer::DIRECTORY_ENV).ok().as_deref())
}

pub struct Config {
    pub data_dir: PathBuf,
    /// [`directory_url`]. `None` orders nothing; uploads and pulls still work.
    pub directory: Option<String>,
    /// The PEM [`ROOTS_ENV`] names, when the operator opted in.
    pub roots_pem: Option<Vec<u8>>,
}

impl Config {
    /// # Errors
    /// The roots file is named but cannot be read.
    pub fn from_env(data_dir: PathBuf) -> io::Result<Self> {
        let roots_pem = match std::env::var_os(ROOTS_ENV) {
            Some(path) if !path.is_empty() => Some(std::fs::read(path)?),
            Some(_) | None => None,
        };
        Ok(Self {
            data_dir,
            directory: directory_url(),
            roots_pem,
        })
    }
}

pub struct Inputs {
    pub records: watch::Receiver<Arc<LocalMachineRecord>>,
    pub views: watch::Receiver<MachinesSnapshot>,
    /// The local Publisher reports confirmed leaves even while other proxies are silent.
    pub served: watch::Receiver<PublishedRoutes>,
    pub exchange: Exchange,
}

/// What Serving admitted on its last pass, reduced to what certificates need.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Seen {
    /// HTTPS hostnames signed specs publish.
    hosts: BTreeSet<IngressHost>,
    /// Every Server holds the Tunnel Door, so Cloudflare serves the certificate.
    tunnel: bool,
    /// Servers with the Public Door closed, which an authority cannot reach.
    closed: BTreeSet<MachineId>,
    /// Addresses a direct challenge must be served on.
    challenge_ips: BTreeSet<IpAddr>,
    cluster: Vec<IpAddr>,
    ordering: Vec<MachineId>,
}

/// What the Publisher loads, and the admitted view it answers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Admitted {
    pub https: Https,
    /// `None` while the held index cannot be read, when nothing is served whatever the view.
    answers: Option<Seen>,
}

/// The handle Serving, runtime rows and the API hold.
#[derive(Clone)]
pub struct Certificates {
    seen: Arc<watch::Sender<Seen>>,
    https: watch::Receiver<Admitted>,
    status: watch::Receiver<Vec<CertificateObservation>>,
    requests: mpsc::Sender<Keep>,
}

impl Certificates {
    /// Serving's admitted Machines and rows, each pass. Never blocks.
    pub fn observe(&self, machines: &[Machine], observations: &[ContainerObservation]) {
        let standing = door_standing(observations);
        let seen = Seen {
            hosts: published_hostnames(observations)
                .filter(|(_, _, protocol)| *protocol == HttpProtocol::Https)
                .map(|(hostname, ..)| hostname)
                .collect(),
            tunnel: standing.public.is_empty() && !standing.closed.is_empty(),
            challenge_ips: ingress_challenge_ips(machines, observations),
            cluster: machines
                .iter()
                .filter_map(|machine| machine.public_ip)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            ordering: ordering_machines(machines, &standing).copied().collect(),
            closed: standing.closed,
        };
        self.seen.send_if_modified(|current| {
            let changed = *current != seen;
            *current = seen;
            changed
        });
    }

    /// What the Publisher loads: pins and HTTP-01 answers for admitted hostnames only.
    #[must_use]
    pub fn https(&self) -> watch::Receiver<Admitted> {
        self.https.clone()
    }

    /// What answers the view last observed, so a load never drops pins the coordinator has
    /// not looked at yet. Once the coordinator stops, its last answer.
    pub async fn answer(&self, https: &mut watch::Receiver<Admitted>) -> Https {
        let seen = self.seen.borrow().clone();
        let _ = https
            .wait_for(|admitted| {
                admitted
                    .answers
                    .as_ref()
                    .is_none_or(|answers| *answers == seen)
            })
            .await;
        https.borrow_and_update().https.clone()
    }

    /// Redacted status per certificate name, as runtime rows report it.
    #[must_use]
    pub fn status(&self) -> watch::Receiver<Vec<CertificateObservation>> {
        self.status.clone()
    }

    /// Keep an operator's pair here and sign it as the name's policy, or sign a clear. The
    /// pair is checked and installed under the coordinator's turn, which also checks again
    /// that this Machine holds the role, before `caller` signs anything.
    ///
    /// # Errors
    /// The pair fails its checks, this Machine may not hold keys, or the signature failed.
    pub async fn publish(
        &self,
        caller: LocalMachine,
        request: PublishCertificateMaterialRequest,
    ) -> Result<CertificateMaterialPublished, PublishError> {
        let PublishCertificateMaterialRequest { hostname, change } = request;
        let fingerprint = match change {
            CertificateMaterialChange::Clear => None,
            CertificateMaterialChange::Set {
                certificate_chain_pem,
                private_key_pem,
            } => {
                let (reply, kept) = oneshot::channel();
                self.requests
                    .send(Keep {
                        record: caller.record(),
                        host: hostname.clone(),
                        chain: certificate_chain_pem,
                        key: Zeroizing::new(private_key_pem),
                        reply,
                    })
                    .await
                    .map_err(|_| PublishError::Unavailable)?;
                Some(kept.await.map_err(|_| PublishError::Unavailable)??)
            }
        };
        caller
            .set_certificate_policy(
                hostname,
                fingerprint.map(crate::machine::CertificateFingerprint),
            )
            .await
            .map_err(PublishError::Policy)?;
        Ok(CertificateMaterialPublished {})
    }
}

/// Why an upload was refused. Never holds key material.
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error("the certificate material was refused: {0}")]
    Material(String),
    #[error("this Server does not hold certificate keys")]
    NotHolder,
    #[error("could not keep the certificate material")]
    Io(#[source] io::Error),
    #[error("the certificate service is not running")]
    Unavailable,
    #[error("{0}")]
    Policy(#[source] LocalMachineError),
}

struct Keep {
    /// The caller's own record, read when it asked, so the role it is checked against is
    /// the caller's and never a wider one.
    record: Arc<LocalMachineRecord>,
    host: CertificateHost,
    chain: String,
    key: Zeroizing<String>,
    reply: oneshot::Sender<Result<Digest, PublishError>>,
}

/// What a task reports back. Each carries the round it started in.
enum Event {
    Challenge {
        host: IngressHost,
        target: Target,
        answer: Option<peer::Challenge>,
        done: oneshot::Sender<()>,
    },
    Adopt {
        target: Target,
        material: Box<Material>,
        from: Option<MachineId>,
        done: oneshot::Sender<Result<(), String>>,
    },
    Ordered {
        host: IngressHost,
        /// The round and held material the turn started on.
        round: Ordering,
        outcome: Outcome,
    },
    Pulled {
        name: CertificateHost,
        from: MachineId,
        fingerprint: Digest,
        failed: bool,
    },
}

enum Outcome {
    /// The next decision is due then, and the route the hostname reached this Cluster by.
    Next(SystemTime, Option<ClusterRoute>),
    Refused {
        kind: CertificateFailureKind,
        reason: String,
    },
    Failed(String),
}

/// One hostname's last word for status.
#[derive(Clone, Debug, Default)]
struct Note {
    route: Option<ClusterRoute>,
    failure: Option<(CertificateFailureKind, String)>,
    failures: u32,
    next: Option<SystemTime>,
    /// The round and held material `next` was decided on.
    on: Option<Ordering>,
}

impl Note {
    /// When the next turn is due in `current`. A time decided on another round or other held
    /// material schedules nothing, so the turn is due now.
    fn due(&self, current: &Ordering) -> Option<SystemTime> {
        self.next.filter(|_| self.on.as_ref() == Some(current))
    }
}

/// What ACME hooks read about one hostname: the round and what is usable in it.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Ordering {
    target: Target,
    held: Option<Validity>,
}

pub struct Service {
    dir: PathBuf,
    policy: CertificatePolicy,
    trust: Trust,
    acme_dir: PathBuf,
    roots: issuer::AcmeRoots,
    /// Set when [`Service::run`] learns this Machine's id.
    issuer: Option<Arc<Issuer>>,
    seen: watch::Receiver<Seen>,
    https: watch::Sender<Admitted>,
    status: watch::Sender<Vec<CertificateObservation>>,
    ordering: watch::Sender<BTreeMap<IngressHost, Ordering>>,
    requests: mpsc::Receiver<Keep>,
    installs: Installs,
    index: Index,
    /// Transfer bytes of pairs offered, read once.
    bundles: BTreeMap<String, Arc<Zeroizing<Vec<u8>>>>,
    challenges: BTreeMap<IngressHost, (Target, peer::Challenge)>,
    orders: BTreeMap<IngressHost, (Target, JoinHandle<()>)>,
    pulls: BTreeMap<CertificateHost, (Target, JoinHandle<()>)>,
    refused: BTreeMap<(MachineId, Digest), SystemTime>,
    notes: BTreeMap<IngressHost, Note>,
    prune: bool,
    /// Files of pins this replaced in `https` since Serving last answered: a load Serving
    /// renders from them names files it has not reported yet.
    handed: BTreeSet<String>,
    /// Pairs read back once because Caddy did not confirm serving them.
    rechecked: BTreeSet<String>,
}

impl Service {
    /// # Errors
    /// The opt-in roots do not parse.
    pub fn new(config: Config) -> io::Result<(Self, Certificates)> {
        let invalid = |what| io::Error::new(io::ErrorKind::InvalidInput, what);
        let (trust, roots) = match &config.roots_pem {
            Some(pem) => (
                Trust::public()
                    .with_roots_pem(pem)
                    .map_err(|_| invalid("PLOYZ_ACME_ROOTS holds no usable root"))?,
                issuer::AcmeRoots::from_pem(pem)
                    .map_err(|_| invalid("PLOYZ_ACME_ROOTS holds no usable root"))?,
            ),
            None => (Trust::public(), issuer::AcmeRoots::default()),
        };
        let dir = config.data_dir.join("certificates");
        let (seen, seen_rx) = watch::channel(Seen::default());
        let (https, https_rx) = watch::channel(Admitted {
            https: Https::default(),
            answers: Some(Seen::default()),
        });
        let (status, status_rx) = watch::channel(Vec::new());
        let (send, requests) = mpsc::channel(8);
        Ok((
            Self {
                dir,
                policy: CertificatePolicy::built_in(config.directory),
                trust,
                acme_dir: config.data_dir.join("acme"),
                roots,
                issuer: None,
                seen: seen_rx,
                https,
                status,
                ordering: watch::Sender::new(BTreeMap::new()),
                requests,
                installs: Installs::under(&config.data_dir),
                index: Index::default(),
                bundles: BTreeMap::new(),
                challenges: BTreeMap::new(),
                orders: BTreeMap::new(),
                pulls: BTreeMap::new(),
                refused: BTreeMap::new(),
                notes: BTreeMap::new(),
                prune: true,
                handed: BTreeSet::new(),
                rechecked: BTreeSet::new(),
            },
            Certificates {
                seen: Arc::new(seen),
                https: https_rx,
                status: status_rx,
                requests: send,
            },
        ))
    }

    pub async fn run(mut self, mut inputs: Inputs, shutdown: CancellationToken) {
        self.issuer = Some(Arc::new(Issuer::new(
            inputs.records.borrow().id(),
            self.acme_dir.clone(),
            self.roots.clone(),
        )));
        let Some(index) = self.load_index(&shutdown).await else {
            return;
        };
        self.index = index;
        self.reread();
        let (events_tx, mut events) = mpsc::channel(64);
        loop {
            let due = self.pass(&mut inputs, &events_tx);
            let wait = due
                .duration_since(SystemTime::now())
                .unwrap_or_default()
                .min(RECHECK);
            tokio::select! {
                biased;
                () = shutdown.cancelled() => break,
                changed = inputs.records.changed() => if changed.is_err() { break },
                changed = self.seen.changed() => if changed.is_err() { break },
                changed = inputs.views.changed() => if changed.is_err() { break },
                changed = inputs.served.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    self.handed.clear();
                }
                Some(event) = events.recv() => {
                    let record = inputs.records.borrow().clone();
                    self.event(&record, event);
                }
                Some(keep) = self.requests.recv() => {
                    let kept = self.keep(&keep.record, &keep.host, &keep.chain, &keep.key);
                    let _ = keep.reply.send(kept);
                }
                () = tokio::time::sleep(wait) => {}
            }
        }
        for (_, (_, task)) in std::mem::take(&mut self.orders) {
            task.abort();
        }
        for (_, (_, task)) in std::mem::take(&mut self.pulls) {
            task.abort();
        }
    }

    /// The held index. One that cannot be read, damaged or written by a newer release, stays
    /// exactly as it is: until it reads, nothing is served, kept, ordered or removed, so an
    /// empty index never replaces it and its pairs are never pruned.
    async fn load_index(&mut self, shutdown: &CancellationToken) -> Option<Index> {
        loop {
            let error = match Index::load(&self.dir) {
                Ok(index) => return Some(index),
                Err(error) => error,
            };
            tracing::error!(
                %error,
                path = %Index::path(&self.dir).display(),
                "cannot read the held certificate index, serving no certificates until it reads"
            );
            self.https
                .send_if_modified(|current| current.answers.take().is_some());
            let retry = tokio::time::sleep(INDEX_RETRY);
            tokio::pin!(retry);
            loop {
                tokio::select! {
                    biased;
                    () = shutdown.cancelled() => return None,
                    Some(keep) = self.requests.recv() => {
                        let _ = keep.reply.send(Err(PublishError::Io(io::Error::new(
                            error.kind(),
                            "the held certificate index cannot be read",
                        ))));
                    }
                    () = &mut retry => break,
                }
            }
        }
    }

    /// Read every indexed pair back once, so a restart serves only files that still check.
    fn reread(&mut self) {
        let now = SystemTime::now();
        let mut broken = Vec::new();
        for name in self.index.names().cloned().collect::<Vec<_>>() {
            for (kept, tag) in self.index.held(&name) {
                match self.read(&name, kept, tag, now) {
                    Some(bundle) => {
                        self.bundles.insert(tag.to_owned(), bundle);
                    }
                    None => broken.push((name.clone(), tag.to_owned())),
                }
            }
        }
        for (name, tag) in broken {
            tracing::warn!(%name, "an installed certificate no longer checks, dropping it");
            self.index.remove(&name, &tag);
            self.prune = true;
        }
        self.save();
    }

    fn read(
        &self,
        name: &CertificateHost,
        kept: &Kept,
        tag: &str,
        now: SystemTime,
    ) -> Option<Arc<Zeroizing<Vec<u8>>>> {
        let installed = Installed::from_tag(tag)?;
        let material = self
            .installs
            .read(&installed, &expect(name, kept), &self.trust, now)
            .ok()?;
        Some(Arc::new(material.to_transfer()))
    }

    fn save(&self) {
        if let Err(error) = self.index.save(&self.dir) {
            tracing::warn!(%error, "could not record held certificates");
        }
    }

    /// Check and install an uploaded pair, under this turn. Its round is the name's current
    /// revision, so only a later change of the name retires it. Conflicting changes leave it
    /// revision 0: it stays while they last, and the write that settles them keeps it only
    /// by naming its leaf, so the Set that settles a conflict finds it here.
    fn keep(
        &mut self,
        record: &LocalMachineRecord,
        host: &CertificateHost,
        chain: &str,
        key: &str,
    ) -> Result<Digest, PublishError> {
        if !record.certificate_holders().contains(&record.id()) {
            return Err(PublishError::NotHolder);
        }
        let revision = round(record, host).map_or(0, |round| round.revision);
        let now = SystemTime::now();
        let material = Material::validate(
            chain.as_bytes(),
            key.as_bytes(),
            &Expect {
                host,
                source: Source::Manual,
                generation: revision,
                fingerprint: None,
            },
            &self.trust,
            now,
        )
        .map_err(|error| PublishError::Material(error.to_string()))?;
        self.install(host.clone(), None, &material)
            .map_err(PublishError::Io)?;
        Ok(material.fingerprint().0)
    }

    fn install(
        &mut self,
        name: CertificateHost,
        binding: Option<Digest>,
        material: &Material,
    ) -> io::Result<()> {
        let installed = self.installs.install(material)?;
        let kept = Kept {
            manual: material.source() == Source::Manual,
            generation: material.generation(),
            binding,
            fingerprint: material.fingerprint().0,
            not_before: plan::seconds(material.not_before()),
            not_after: plan::seconds(material.not_after()),
        };
        self.bundles
            .insert(installed.tag().to_owned(), Arc::new(material.to_transfer()));
        self.index.insert(name, installed.tag().to_owned(), kept);
        self.index.save(&self.dir)
    }

    fn event(&mut self, record: &LocalMachineRecord, event: Event) {
        match event {
            Event::Challenge {
                host,
                target,
                answer,
                done,
            } => {
                match answer {
                    Some(answer) if self.orders.get(&host).is_some_and(|(t, _)| *t == target) => {
                        self.challenges.insert(host, (target, answer));
                    }
                    Some(_) => {}
                    None => {
                        if self
                            .challenges
                            .get(&host)
                            .is_some_and(|(t, _)| *t == target)
                        {
                            self.challenges.remove(&host);
                        }
                    }
                }
                let _ = done.send(());
            }
            Event::Adopt {
                target,
                material,
                from,
                done,
            } => {
                let adopted = self.adopt(record, &target, &material);
                if let Some(from) = from {
                    self.pulls.remove(&target.name);
                    if adopted.is_err() {
                        self.refused.insert(
                            (from, material.fingerprint().0),
                            SystemTime::now() + REFUSED_FOR,
                        );
                    }
                }
                let _ = done.send(adopted);
            }
            Event::Ordered {
                host,
                round,
                outcome,
            } => {
                if self
                    .orders
                    .get(&host)
                    .is_some_and(|(t, _)| *t == round.target)
                {
                    self.orders.remove(&host);
                }
                let late = self
                    .ordering
                    .borrow()
                    .get(&host)
                    .is_none_or(|current| current.target != round.target);
                if late {
                    return;
                }
                let note = self.notes.entry(host).or_default();
                note.on = Some(round);
                let (kind, reason) = match outcome {
                    Outcome::Next(at, route) => {
                        note.route = route.or(note.route);
                        note.failure = None;
                        note.failures = 0;
                        note.next = Some(at);
                        return;
                    }
                    Outcome::Refused { kind, reason } => (kind, reason),
                    Outcome::Failed(reason) => (CertificateFailureKind::Authority, reason),
                };
                note.failures = note.failures.saturating_add(1);
                note.failure = Some((kind, reason));
                note.next = Some(
                    SystemTime::now()
                        + issuance_backoff(
                            note.failures,
                            self.policy.backoff_base(),
                            self.policy.backoff_cap(),
                        ),
                );
            }
            Event::Pulled {
                name,
                from,
                fingerprint,
                failed,
            } => {
                self.pulls.remove(&name);
                if failed {
                    self.refused
                        .insert((from, fingerprint), SystemTime::now() + REFUSED_FOR);
                }
            }
        }
    }

    /// Keep material a task brought back, only while this Machine holds the role and its
    /// round is still the current round of a name it wants or that an upload holds.
    fn adopt(
        &mut self,
        record: &LocalMachineRecord,
        target: &Target,
        material: &Material,
    ) -> Result<(), String> {
        if !record.certificate_holders().contains(&record.id()) {
            return Err("this Server no longer holds certificate keys".to_owned());
        }
        let current = round(record, &target.name).map_err(|error| error.to_string())?;
        let still = match target.manual {
            Some(fingerprint) => current.manual == Some(fingerprint),
            None => {
                current.manual.is_none()
                    && current.revision == target.generation
                    && current.binding == target.binding
            }
        };
        let kept = material.host() == &target.name
            && material.generation() == target.generation
            && (material.source() == Source::Manual) == target.manual.is_some()
            && target
                .manual
                .is_none_or(|fingerprint| material.fingerprint().0 == fingerprint);
        if !(still && kept) {
            return Err("the certificate's round is no longer current".to_owned());
        }
        self.install(target.name.clone(), target.binding, material)
            .map_err(|error| error.to_string())
    }

    /// One full look. Returns when the next look is due.
    fn pass(&mut self, inputs: &mut Inputs, events: &mpsc::Sender<Event>) -> SystemTime {
        let now = SystemTime::now();
        let record = inputs.records.borrow().clone();
        let seen = self.seen.borrow().clone();
        let view = inputs.views.borrow().clone();
        let (served, named) = {
            let routes = inputs.served.borrow();
            (
                routes.certificates.clone(),
                routes.certificate_files.clone(),
            )
        };
        let me = record.id();
        let holders = record.certificate_holders();
        let holding = holders.contains(&me) && record.machine().is_some();

        // Retire pairs a later round replaced. A conflict keeps them on disk, unserved.
        self.refused.retain(|_, until| now < *until);
        if self.index.retain(|name, kept| {
            round(&record, name).map_or(true, |round| kept.retained(round, now))
        }) {
            self.prune = true;
            self.save();
        }

        // Every member reports the rounds, but only a holder acts on them.
        let mut wanted = BTreeMap::new();
        let mut conflicts = BTreeMap::new();
        if record.machine().is_some() {
            for host in &seen.hosts {
                match plan::target(host, |name| round(&record, name)) {
                    Ok(target) => {
                        wanted.insert(host.clone(), target);
                    }
                    Err(conflict) => {
                        conflicts.insert(CertificateHost::from(host.clone()), conflict);
                    }
                }
            }
        }
        let targets = if holding {
            wanted.clone()
        } else {
            BTreeMap::new()
        };

        // Stop work for a round that is no longer current, before anything is served.
        let ordering: BTreeMap<_, _> = targets
            .iter()
            .filter(|(_, target)| target.manual.is_none())
            .map(|(host, target)| {
                let held =
                    plan::best(self.index.held(&target.name), target, now).map(|(kept, _)| {
                        Validity {
                            not_before: kept.not_before(),
                            not_after: kept.not_after(),
                        }
                    });
                (
                    host.clone(),
                    Ordering {
                        target: target.clone(),
                        held,
                    },
                )
            })
            .collect();
        let acme =
            self.policy.directory_url().is_some() && !seen.tunnel && !seen.closed.contains(&me);
        self.orders.retain(|host, (started, task)| {
            let current = acme && ordering.get(host).is_some_and(|o| o.target == *started);
            if !current {
                task.abort();
            }
            current
        });
        let orders = &self.orders;
        self.challenges
            .retain(|host, (started, _)| orders.get(host).is_some_and(|(t, _)| t == started));
        let names: BTreeSet<_> = targets.values().map(|target| target.name.clone()).collect();
        let rounds: BTreeSet<_> = targets.values().collect();
        self.pulls.retain(|_, (started, task)| {
            let current = rounds.contains(started);
            if !current {
                task.abort();
            }
            current
        });
        self.ordering.send_if_modified(|current| {
            let changed = *current != ordering;
            *current = ordering.clone();
            changed
        });

        // A pin Caddy does not confirm may have lost its files: read it back once and drop
        // it if it no longer checks, so the next look serves another pair or none.
        if let Some(served) = &served {
            self.recheck(&targets, served, now);
        }

        // What Caddy loads.
        let mut https = Https::default();
        for (host, target) in &targets {
            if let Some((kept, tag)) = plan::best(self.index.held(&target.name), target, now)
                && let Some(pinned) = pinned(tag, kept.fingerprint)
            {
                https.certificates.insert(host.clone(), pinned);
            }
        }
        let mut answers: Vec<(IngressHost, peer::Challenge)> = self
            .challenges
            .iter()
            .map(|(host, (_, answer))| (host.clone(), answer.clone()))
            .collect();
        let machines: Vec<Machine> = view
            .as_deref()
            .map(|view| view.observations.clone())
            .unwrap_or_default();
        let publics: BTreeMap<MachineId, &Public> = view
            .as_deref()
            .map(|view| {
                machines
                    .iter()
                    .filter(|machine| machine.id != me && holders.contains(&machine.id))
                    .filter_map(|machine| Some((machine.id, view.certificates(machine)?)))
                    .collect()
            })
            .unwrap_or_default();
        for public in publics.values() {
            answers.extend(
                public
                    .challenges
                    .iter()
                    .map(|(host, answer)| (host.clone(), answer.clone())),
            );
        }
        for (host, answer) in answers {
            if targets.contains_key(&host) {
                https.challenges.entry(host).or_default().insert(Http01 {
                    token: answer.token,
                    key_authorization: answer.key_authorization,
                });
            }
        }
        let replaced = pinned_files(&self.https.borrow().https);
        let pins_changed = replaced != pinned_files(&https);
        let admitted = Admitted {
            https,
            answers: Some(seen.clone()),
        };
        self.https.send_if_modified(|current| {
            let changed = *current != admitted;
            *current = admitted;
            changed
        });
        if pins_changed {
            self.handed.extend(replaced);
            inputs.served.mark_unchanged();
        }

        // What holders may pull: only pairs of the current round Caddy confirmed serving.
        let mut public = Public {
            offers: BTreeMap::new(),
            challenges: self
                .challenges
                .iter()
                .filter(|(host, _)| targets.contains_key(*host))
                .map(|(host, (_, answer))| (host.clone(), answer.clone()))
                .collect(),
        };
        let mut bundles = BTreeMap::new();
        for (host, target) in &targets {
            let Some((kept, tag)) = plan::best(self.index.held(&target.name), target, now) else {
                continue;
            };
            let confirmed = served
                .as_ref()
                .and_then(|served| served.get(host))
                .is_some_and(|fingerprint| *fingerprint == kept.fingerprint);
            if confirmed && let Some(bundle) = self.bundles.get(tag) {
                public
                    .offers
                    .insert(target.name.clone(), plan::offer(kept, target));
                bundles.insert(target.name.clone(), Arc::clone(bundle));
            }
        }
        let mut eligible: BTreeSet<MachineId> = machines
            .iter()
            .map(|machine| machine.id)
            .filter(|id| holders.contains(id))
            .collect();
        if holding {
            eligible.insert(me);
        }
        inputs.exchange.publish(eligible, names, public, bundles);

        // Pull the current round from the first holder offering it.
        for target in targets.values() {
            if self.pulls.contains_key(&target.name) {
                continue;
            }
            let held =
                plan::best(self.index.held(&target.name), target, now).map(|(kept, _)| *kept);
            if !plan::wants_pull(
                held.as_ref(),
                target,
                self.policy.renew_at_lifetime_fraction(),
                now,
            ) {
                continue;
            }
            let offers: BTreeMap<MachineId, Offer> = publics
                .iter()
                .filter_map(|(id, public)| Some((*id, public.offers.get(&target.name)?.clone())))
                .collect();
            let refused: BTreeSet<_> = self.refused.keys().copied().collect();
            let ranked = issuer::ranked(&target.name, &holders);
            let Some((from, offer)) =
                plan::pull(target, held.as_ref(), &ranked, &offers, &refused, now)
            else {
                continue;
            };
            let Some(source) = machines.iter().find(|machine| machine.id == from).cloned() else {
                continue;
            };
            let task = tokio::spawn(fetch(
                inputs.exchange.clone(),
                source,
                target.clone(),
                offer.clone(),
                self.trust.clone(),
                events.clone(),
            ));
            self.pulls
                .insert(target.name.clone(), (target.clone(), task));
        }

        // Order exact names in ACME rounds when the issuer's last word says it is time.
        let mut due = now + RECHECK;
        if let Some(issuer) = &self.issuer {
            issuer.forget(|host| ordering.contains_key(host));
        }
        if acme && let Some(issuer) = &self.issuer {
            for (host, target) in &targets {
                if target.manual.is_some() || self.orders.contains_key(host) {
                    continue;
                }
                let next = self
                    .notes
                    .get(host)
                    .zip(ordering.get(host))
                    .and_then(|(note, current)| note.due(current));
                if let Some(next) = next.filter(|next| now < *next) {
                    due = due.min(next);
                    continue;
                }
                let task = tokio::spawn(order(Order {
                    issuer: Arc::clone(issuer),
                    policy: self.policy.clone(),
                    host: host.clone(),
                    holders: holders.clone(),
                    seen: seen.clone(),
                    hooks: Turn {
                        target: target.clone(),
                        held: ordering.get(host).and_then(|ordering| ordering.held),
                        trust: self.trust.clone(),
                        ordering: self.ordering.subscribe(),
                        events: events.clone(),
                    },
                }));
                self.orders.insert(host.clone(), (target.clone(), task));
            }
        }
        if let Some(until) = self.refused.values().min() {
            due = due.min(*until);
        }

        self.notes.retain(|host, _| targets.contains_key(host));
        let evidence = if holding {
            Evidence::Served(served.as_ref())
        } else {
            Evidence::Offered(&publics)
        };
        self.report(&seen, &wanted, &conflicts, &evidence, now);
        self.prune_unserved(named.as_ref());
        due
    }

    fn recheck(
        &mut self,
        targets: &BTreeMap<IngressHost, Target>,
        served: &BTreeMap<IngressHost, Digest>,
        now: SystemTime,
    ) {
        let mut broken = Vec::new();
        for (host, target) in targets {
            let Some((kept, tag)) = plan::best(self.index.held(&target.name), target, now) else {
                continue;
            };
            if served.get(host) == Some(&kept.fingerprint) {
                self.rechecked.remove(tag);
            } else if self.rechecked.insert(tag.to_owned())
                && self.read(&target.name, kept, tag, now).is_none()
            {
                broken.push((target.name.clone(), tag.to_owned()));
            }
        }
        for (name, tag) in broken {
            tracing::warn!(%name, "a pinned certificate no longer checks, dropping it");
            self.index.remove(&name, &tag);
            self.bundles.remove(&tag);
            self.prune = true;
            self.save();
        }
    }

    /// Remove pairs no longer indexed once nothing Caddy may load names them: its running
    /// config, a load in flight, the file a restart reads, or pins Serving may still render.
    /// A refused load can still fall back to what it served before.
    fn prune_unserved(&mut self, named: Option<&BTreeSet<String>>) {
        if !self.prune {
            return;
        }
        let Some(named) = named else { return };
        let keep: BTreeSet<Installed> = self.index.tags().filter_map(Installed::from_tag).collect();
        let kept: BTreeSet<String> = keep
            .iter()
            .flat_map(|installed| [installed.certificate_file(), installed.key_file()])
            .collect();
        if !named
            .iter()
            .chain(&self.handed)
            .all(|file| kept.contains(file))
        {
            return;
        }
        match self.installs.prune(&keep) {
            Ok(()) => {
                let tags: BTreeSet<&str> = self.index.tags().collect();
                self.bundles.retain(|tag, _| tags.contains(tag.as_str()));
                self.prune = false;
            }
            Err(error) => tracing::warn!(%error, "could not remove retired certificates"),
        }
    }
}

/// The signed policy of `name` as a round. Missing and cleared both leave ACME in charge.
fn round(record: &LocalMachineRecord, name: &CertificateHost) -> Result<Round, SettingConflict> {
    let policy = record.certificate_policy(name)?;
    Ok(Round {
        manual: match policy.state {
            Declared::Set(fingerprint) => Some(fingerprint.0),
            Declared::Missing | Declared::Cleared => None,
        },
        revision: policy.revision,
        binding: policy.binding,
    })
}

fn expect<'a>(name: &'a CertificateHost, kept: &Kept) -> Expect<'a> {
    Expect {
        host: name,
        source: if kept.manual {
            Source::Manual
        } else {
            Source::Acme
        },
        generation: kept.generation,
        fingerprint: Some(Fingerprint(kept.fingerprint)),
    }
}

fn pinned_files(https: &Https) -> BTreeSet<String> {
    https
        .certificates
        .values()
        .flat_map(|pinned| [pinned.certificate.clone(), pinned.key.clone()])
        .collect()
}

/// The pin for an installed pair, by file names under the certificate directory.
fn pinned(tag: &str, fingerprint: Digest) -> Option<Pinned> {
    let installed = Installed::from_tag(tag)?;
    Some(Pinned {
        certificate: installed.certificate_file(),
        key: installed.key_file(),
        fingerprint,
    })
}

#[cfg(test)]
mod tests;
