use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chrono::{DateTime, SecondsFormat, Utc};
use iroh::{
    Endpoint,
    endpoint::{AfterHandshakeOutcome, Connection, EndpointHooks, Side, presets},
    protocol::Router,
};
use ployz_core::{
    CertificateAvailability, CertificateBackoff, CertificateFailureKind, CertificateHost,
    CertificateMaterialChange, CertificatePolicy, IngressHost, Machine, MachineId,
    PublishCertificateMaterialRequest, issuance_backoff,
};
use ployz_decide::{certificate_transfer::Policy, issuance::ATTEMPT_WINDOW};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, ExtendedKeyUsagePurpose, IsCa, Issuer,
    KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
};
use tokio::{sync::watch, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use super::{
    Certificates, Config, Event, Inputs, Note, Ordering, Service,
    index::Index,
    plan::{self, Kept, Target},
};
use crate::{
    certificates::{
        material::{Expect, Installs, Material, Source, Trust},
        peer::{self, Challenge, Exchange, Offer, Pairs, Public},
    },
    ingress::{Https, PublishedRoutes},
    machine::{
        CertificateFingerprint, Declared, LocalMachine, LocalMachineRecord, LocalMachineStore,
        RecordOwner,
        test_support::{concurrent_certificate_policy, founder},
        waypost::endpoint_key,
    },
    owners::{MachinesSnapshot, ViewedMachines},
};

const DAY: u64 = 86_400;

fn name(value: &str) -> CertificateHost {
    CertificateHost::parse(value).unwrap()
}

fn hostname(value: &str) -> IngressHost {
    IngressHost::parse(value).unwrap()
}

fn now() -> SystemTime {
    SystemTime::now()
}

fn secs() -> u64 {
    plan::seconds(now())
}

fn kept(manual: bool, generation: u64, fingerprint: u8) -> Kept {
    Kept {
        manual,
        generation,
        binding: bound(generation),
        fingerprint: [fingerprint; 32],
        not_before: secs() - DAY,
        not_after: secs() + 60 * DAY,
    }
}

/// Stands for the digest of the changes a revision resolves from.
fn bound(revision: u64) -> Option<[u8; 32]> {
    (revision != 0).then(|| [u8::try_from(revision).unwrap(); 32])
}

fn round(manual: Option<u8>, revision: u64) -> Policy {
    Policy {
        manual: manual.map(|byte| [byte; 32]),
        revision,
        binding: bound(revision),
    }
}

#[test]
fn the_exact_setting_then_a_covering_wildcard_then_acme_decide_the_round() {
    let app = hostname("app.example.com");
    let cases: [(&str, Policy, Policy, Target); 4] = [
        (
            "exact manual wins over the wildcard",
            round(Some(1), 3),
            round(Some(2), 5),
            Target {
                name: name("app.example.com"),
                generation: 3,
                binding: bound(3),
                manual: Some([1; 32]),
            },
        ),
        (
            "a wildcard declared first covers a hostname with no setting",
            round(None, 0),
            round(Some(2), 5),
            Target {
                name: name("*.example.com"),
                generation: 5,
                binding: bound(5),
                manual: Some([2; 32]),
            },
        ),
        (
            "a cleared exact name falls to the wildcard, as published material did",
            round(None, 4),
            round(Some(2), 5),
            Target {
                name: name("*.example.com"),
                generation: 5,
                binding: bound(5),
                manual: Some([2; 32]),
            },
        ),
        (
            "a clear orders again at the new revision",
            round(None, 4),
            round(None, 0),
            Target {
                name: name("app.example.com"),
                generation: 4,
                binding: bound(4),
                manual: None,
            },
        ),
    ];
    for (why, exact, wildcard, expected) in cases {
        let target = plan::target::<()>(&app, |asked| {
            Ok(if asked.is_wildcard() { wildcard } else { exact })
        });
        assert_eq!(target, Ok(expected), "{why}");
    }
    let conflicted = plan::target(&app, |asked| {
        if asked.is_wildcard() {
            Err("conflict")
        } else {
            Ok(round(None, 0))
        }
    });
    assert_eq!(
        conflicted,
        Err("conflict"),
        "a conflicting wildcard fails closed"
    );
}

#[test]
fn a_later_change_retires_material_and_an_older_one_never_does() {
    let at = now();
    let upload = kept(true, 4, 7);
    let acme = kept(false, 4, 8);
    let cases = [
        (
            "an upload waits for its own signature",
            upload,
            round(Some(9), 4),
            true,
        ),
        (
            "an upload is kept once signed",
            upload,
            round(Some(7), 5),
            true,
        ),
        (
            "an older clear cannot retire a newer upload",
            upload,
            round(None, 3),
            true,
        ),
        (
            "a later clear retires an upload",
            upload,
            round(None, 5),
            false,
        ),
        (
            "a later upload retires an upload",
            upload,
            round(Some(9), 5),
            false,
        ),
        (
            "ACME material of the round is kept",
            acme,
            round(None, 4),
            true,
        ),
        (
            "a clear starts a new ACME round",
            acme,
            round(None, 5),
            false,
        ),
        (
            "manual material replaces ACME material",
            acme,
            round(Some(7), 5),
            false,
        ),
        (
            "other changes at the same revision are another round",
            acme,
            Policy {
                binding: Some([0xee; 32]),
                ..round(None, 4)
            },
            false,
        ),
    ];
    for (why, kept, round, retained) in cases {
        assert_eq!(kept.retained(&round, at), retained, "{why}");
    }
    let mut expired = acme;
    expired.not_after = secs();
    assert!(
        !expired.retained(&round(None, 4), at),
        "expired material is dropped"
    );
}

#[test]
fn a_pull_takes_the_first_ranked_holder_offering_exactly_this_round() {
    let [a, b, c] = [
        MachineId::random(),
        MachineId::random(),
        MachineId::random(),
    ];
    let ranked = [a, b, c];
    let target = Target {
        name: name("app.example.com"),
        generation: 2,
        binding: bound(2),
        manual: None,
    };
    let offer = |generation, fingerprint, manual, expires: u64| Offer {
        generation,
        fingerprint: [fingerprint; 32],
        manual,
        expires: i64::try_from(expires).unwrap(),
    };
    let live = secs() + 30 * DAY;
    let offers: BTreeMap<_, _> = [
        (a, offer(1, 1, false, live)),
        (b, offer(2, 2, false, live)),
        (c, offer(2, 3, false, live)),
    ]
    .into();
    let none = BTreeSet::new();
    let pulled = |held: Option<&Kept>, refused: &BTreeSet<_>| {
        plan::pull(&target, held, &ranked, &offers, refused, now()).map(|(from, _)| from)
    };
    assert_eq!(
        pulled(None, &none),
        Some(b),
        "an older round is never pulled"
    );
    assert_eq!(
        pulled(None, &[(b, [2; 32])].into()),
        Some(c),
        "a refused offer passes to the next holder"
    );
    let mut held = kept(false, 2, 9);
    held.not_after = live + 1;
    assert_eq!(
        pulled(Some(&held), &none),
        None,
        "nothing later than what is held"
    );

    let manual = Target {
        manual: Some([3; 32]),
        ..target.clone()
    };
    let manual_offers: BTreeMap<_, _> = [
        (a, offer(2, 2, true, live)),
        (b, offer(2, 3, false, live)),
        (c, offer(2, 3, true, secs())),
    ]
    .into();
    assert_eq!(
        plan::pull(&manual, None, &ranked, &manual_offers, &none, now()),
        None,
        "only the signed leaf, as manual material, while it lasts"
    );
}

#[test]
fn a_damaged_index_never_reads_as_nothing_held() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = Index::default();
    index.insert(name("app.example.com"), "tag".to_owned(), kept(true, 1, 1));
    index.save(dir.path()).unwrap();
    assert_eq!(Index::load(dir.path()).unwrap(), index);
    std::fs::write(Index::path(dir.path()), b"{").unwrap();
    assert!(Index::load(dir.path()).is_err());
}

struct Ca {
    pem: String,
    issuer: Issuer<'static, KeyPair>,
}

fn ca() -> Ca {
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let pem = params.self_signed(&key).unwrap().pem();
    Ca {
        pem,
        issuer: Issuer::new(params, key),
    }
}

fn set(ca: &Ca, host: &str) -> PublishCertificateMaterialRequest {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let mut params = CertificateParams::new(vec![host.to_owned()]).unwrap();
    params.not_before = (now() - Duration::from_secs(DAY)).into();
    params.not_after = (now() + Duration::from_secs(30 * DAY)).into();
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    PublishCertificateMaterialRequest {
        hostname: name(host),
        change: CertificateMaterialChange::Set {
            certificate_chain_pem: params.signed_by(&key, &ca.issuer).unwrap().pem(),
            private_key_pem: key.serialize_pem(),
        },
    }
}

fn clear(host: &str) -> PublishCertificateMaterialRequest {
    PublishCertificateMaterialRequest {
        hostname: name(host),
        change: CertificateMaterialChange::Clear,
    }
}

fn coordinate(
    data: &Path,
    roots: &[u8],
    directory: Option<String>,
    records: &watch::Sender<Arc<LocalMachineRecord>>,
    views: &watch::Sender<MachinesSnapshot>,
    served: &watch::Sender<PublishedRoutes>,
    exchange: &Exchange,
) -> (Certificates, CancellationToken, JoinHandle<()>) {
    let (service, certificates) = Service::new(Config {
        data_dir: data.to_owned(),
        directory,
        roots_pem: Some(roots.to_owned()),
    })
    .unwrap();
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(service.run(
        Inputs {
            records: records.subscribe(),
            views: views.subscribe(),
            served: served.subscribe(),
            exchange: exchange.clone(),
        },
        shutdown.clone(),
    ));
    (certificates, shutdown, task)
}

/// Counts the transfers this Server's endpoint answered, once each connection closes.
#[derive(Debug)]
struct Answered(Arc<watch::Sender<usize>>);

impl EndpointHooks for Answered {
    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        if conn.side() == Side::Server {
            let closed = conn.weak_handle().closed();
            let answered = Arc::clone(&self.0);
            tokio::spawn(async move {
                closed.await;
                answered.send_modify(|count| *count += 1);
            });
        }
        AfterHandshakeOutcome::accept()
    }
}

/// One Server holding the ingress role, its coordinator, and Caddy's confirmations.
struct Lab {
    local: LocalMachine,
    row: Machine,
    rows: Vec<Machine>,
    records: watch::Sender<Arc<LocalMachineRecord>>,
    served: watch::Sender<PublishedRoutes>,
    views: watch::Sender<MachinesSnapshot>,
    exchange: Exchange,
    router: Router,
    roots: Vec<u8>,
    data: PathBuf,
    certificates: Certificates,
    public: watch::Receiver<Public>,
    answered: watch::Receiver<usize>,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
    dir: tempfile::TempDir,
}

impl Lab {
    async fn new(ca: &Ca) -> Self {
        let [lab] = Self::cluster(ca, ["edge"], |_| {}).await;
        lab
    }

    /// Servers that each hold the ingress role and list every one of them, each its own
    /// founder, so a signed policy is each one's own write. `prepare` sees each store first.
    async fn cluster<const N: usize>(
        ca: &Ca,
        names: [&str; N],
        prepare: impl Fn(&mut LocalMachineStore),
    ) -> [Self; N] {
        let dirs = names.map(|_| tempfile::tempdir().unwrap());
        let mut stores: Vec<_> = dirs
            .iter()
            .zip(names)
            .map(|(dir, name)| founder(&dir.path().join("record"), name))
            .collect();
        let rows: Vec<Machine> = stores
            .iter()
            .map(|store| store.record().machine().unwrap().clone())
            .collect();
        let mut labs = Vec::new();
        for ((mut store, dir), row) in stores.drain(..).zip(dirs).zip(rows.iter().cloned()) {
            prepare(&mut store);
            store.set_assignments_for_test(rows.clone());
            let key = endpoint_key(store.record());
            let local = LocalMachine::new(RecordOwner::spawn(store).unwrap())
                .without_docker_or_volume_plugin();
            let (records, watched) = watch::channel(local.record());
            let (answers, answered) = watch::channel(0);
            let endpoint = Endpoint::builder(presets::Minimal)
                .secret_key(key)
                .hooks(Answered(Arc::new(answers)))
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")
                .unwrap()
                .bind()
                .await
                .unwrap();
            let exchange = Exchange::new(watched, endpoint.clone());
            let router = Router::builder(endpoint)
                .accept(peer::ALPN, exchange.clone())
                .spawn();
            let served = watch::Sender::new(PublishedRoutes::default());
            let views = watch::Sender::new(None);
            let roots = ca.pem.clone().into_bytes();
            let data = dir.path().join("data");
            let (certificates, shutdown, task) =
                coordinate(&data, &roots, None, &records, &views, &served, &exchange);
            let public = exchange.watch();
            labs.push(Self {
                local,
                row,
                rows: rows.clone(),
                records,
                served,
                views,
                exchange,
                router,
                roots,
                data,
                certificates,
                public,
                answered,
                shutdown,
                task,
                dir,
            });
        }
        let labs: [Self; N] = labs.try_into().ok().unwrap();
        for lab in &labs {
            for other in labs.iter().filter(|other| other.row.id != lab.row.id) {
                let addr = *other.router.endpoint().bound_sockets().first().unwrap();
                lab.exchange.route_for_test(other.row.id, addr);
            }
        }
        labs
    }

    /// Stop the coordinator and everything it offered, as a stopped daemon does, then run a
    /// fresh one on the same files, as a daemon start does.
    async fn restart(&mut self, directory: Option<String>) {
        self.shutdown.cancel();
        (&mut self.task).await.unwrap();
        self.exchange.publish(
            BTreeSet::new(),
            BTreeSet::new(),
            Public::default(),
            BTreeMap::new(),
            Arc::new(Pairs {
                installs: Installs::under(&self.data),
                trust: Trust::public(),
            }),
        );
        (self.certificates, self.shutdown, self.task) = coordinate(
            &self.data,
            &self.roots,
            directory,
            &self.records,
            &self.views,
            &self.served,
            &self.exchange,
        );
    }

    /// Show this Server what `others` announce, live, as owner reports do.
    fn hear(&self, others: &[&Self]) {
        let rows: Vec<Machine> = std::iter::once(&self.row)
            .chain(others.iter().map(|other| &other.row))
            .cloned()
            .collect();
        let mut heard: Vec<(Machine, watch::Receiver<Public>)> = others
            .iter()
            .map(|other| (other.row.clone(), other.exchange.watch()))
            .collect();
        let views = self.views.clone();
        tokio::spawn(async move {
            loop {
                let mut view = ViewedMachines::new(rows.clone(), Vec::new());
                for (row, public) in &mut heard {
                    view.announce_for_test(row, public.borrow_and_update().clone());
                }
                views.send_replace(Some(Arc::new(view)));
                let changes = heard
                    .iter_mut()
                    .map(|(_, public)| Box::pin(public.changed()));
                if futures_util::future::select_all(changes).await.0.is_err() {
                    break;
                }
            }
        });
    }

    async fn publish(&self, request: PublishCertificateMaterialRequest) {
        self.certificates
            .publish(self.local.clone(), request)
            .await
            .unwrap();
        self.refresh();
    }

    /// Hand the coordinator this Server's record after a write, which reloads its
    /// assignments, with the test's assignments put back.
    fn refresh(&self) {
        let mut record = self.local.record();
        Arc::make_mut(&mut record).set_assignments_for_test(self.rows.clone());
        self.records.send_replace(record);
    }

    fn admit(&self, hosts: &[&str]) {
        self.certificates.seen.send_modify(|seen| {
            seen.hosts = hosts.iter().map(|host| hostname(host)).collect();
        });
    }

    fn serve(&self, host: &str, fingerprint: [u8; 32]) {
        self.served.send_modify(|routes| {
            routes.certificates = Some([(hostname(host), fingerprint)].into());
        });
    }

    /// Return once a whole look that began after this call has finished, pruning included:
    /// a passing hostname's row appears, then goes.
    async fn looked(&self) {
        let passing = hostname("passing.example.net");
        for admitted in [true, false] {
            self.certificates.seen.send_modify(|seen| {
                if admitted {
                    seen.hosts.insert(passing.clone());
                } else {
                    seen.hosts.remove(&passing);
                }
            });
            let mut status = self.certificates.status();
            tokio::time::timeout(
                Duration::from_secs(10),
                status.wait_for(|rows| {
                    rows.iter()
                        .any(|row| row.hostname == CertificateHost::from(passing.clone()))
                        == admitted
                }),
            )
            .await
            .expect("the coordinator looks again")
            .unwrap();
        }
    }

    #[expect(clippy::let_and_return, reason = "the guard borrows the receiver")]
    async fn pins(&self, until: impl Fn(&Https) -> bool) -> Https {
        let mut https = self.certificates.https();
        let pins = tokio::time::timeout(
            Duration::from_secs(10),
            https.wait_for(|admitted| until(&admitted.https)),
        )
        .await
        .expect("Caddy's pins settle")
        .unwrap()
        .https
        .clone();
        pins
    }

    #[expect(clippy::let_and_return, reason = "the guard borrows the receiver")]
    async fn offers(&self, until: impl Fn(&Public) -> bool) -> Public {
        let mut public = self.public.clone();
        let offers = tokio::time::timeout(
            Duration::from_secs(10),
            public.wait_for(|public| until(public)),
        )
        .await
        .expect("the offers settle")
        .unwrap()
        .clone();
        offers
    }
}

#[tokio::test]
async fn an_upload_is_served_offered_once_confirmed_and_withdrawn_by_its_clear() {
    let ca = ca();
    let lab = Lab::new(&ca).await;
    let app = "app.example.com";
    lab.admit(&[app]);
    lab.publish(set(&ca, app)).await;
    let pinned = lab
        .pins(|https| https.certificates.contains_key(&hostname(app)))
        .await;
    let fingerprint = pinned.certificates.get(&hostname(app)).unwrap().fingerprint;
    assert!(
        lab.public.borrow().offers.is_empty(),
        "nothing is offered before Caddy confirms serving it"
    );
    assert_eq!(
        lab.certificates.status().borrow().first().unwrap().status,
        CertificateAvailability::Pending
    );

    lab.serve(app, fingerprint);
    let offered = lab.offers(|public| !public.offers.is_empty()).await;
    let offer = offered.offers.get(&name(app)).unwrap();
    assert!(offer.manual && offer.fingerprint == fingerprint);
    let revision = lab
        .local
        .record()
        .certificate_policy(&name(app))
        .unwrap()
        .revision;
    assert_eq!(
        offer.generation, revision,
        "the offer names the signed round"
    );
    let mut status = lab.certificates.status();
    tokio::time::timeout(
        Duration::from_secs(10),
        status.wait_for(|rows| {
            rows.first()
                .is_some_and(|row| row.status == CertificateAvailability::Available)
        }),
    )
    .await
    .unwrap()
    .unwrap();

    lab.publish(clear(app)).await;
    lab.pins(|https| https.certificates.is_empty()).await;
    lab.offers(|public| public.offers.is_empty()).await;
    lab.shutdown.cancel();
}

#[tokio::test]
async fn a_wildcard_sent_before_any_hostname_is_held_unserved_until_one_is_admitted() {
    let ca = ca();
    let lab = Lab::new(&ca).await;
    lab.publish(set(&ca, "*.example.com")).await;
    lab.admit(&["other.example.org"]);
    let unrelated = lab.pins(|_| true).await;
    assert!(
        unrelated.certificates.is_empty(),
        "a held wildcard serves nothing alone"
    );

    lab.admit(&["app.example.com"]);
    let pinned = lab
        .pins(|https| {
            https
                .certificates
                .contains_key(&hostname("app.example.com"))
        })
        .await;
    let fingerprint = pinned
        .certificates
        .get(&hostname("app.example.com"))
        .unwrap()
        .fingerprint;
    lab.serve("app.example.com", fingerprint);
    let offered = lab.offers(|public| !public.offers.is_empty()).await;
    assert_eq!(
        offered.offers.keys().collect::<Vec<_>>(),
        [&name("*.example.com")],
        "the wildcard is offered under its own name"
    );

    lab.admit(&[]);
    lab.pins(|https| https.certificates.is_empty()).await;
    lab.offers(|public| public.offers.is_empty()).await;
    lab.shutdown.cancel();
}

#[tokio::test]
async fn losing_the_role_drops_pins_and_offers_at_once() {
    let ca = ca();
    let lab = Lab::new(&ca).await;
    let app = "app.example.com";
    lab.admit(&[app]);
    lab.publish(set(&ca, app)).await;
    let pinned = lab
        .pins(|https| https.certificates.contains_key(&hostname(app)))
        .await;
    lab.serve(
        app,
        pinned.certificates.get(&hostname(app)).unwrap().fingerprint,
    );
    lab.offers(|public| !public.offers.is_empty()).await;

    lab.records.send_modify(|record| {
        let record = Arc::make_mut(record);
        let mut rows = record.assignments().to_vec();
        for row in &mut rows {
            row.accepts_ingress = false;
        }
        record.set_assignments_for_test(rows);
    });
    lab.pins(|https| https.certificates.is_empty()).await;
    lab.offers(|public| public.offers.is_empty()).await;
    lab.shutdown.cancel();
}

#[tokio::test]
async fn a_pin_caddy_stops_confirming_is_read_back_and_dropped_when_its_files_are_gone() {
    let ca = ca();
    let lab = Lab::new(&ca).await;
    let app = "app.example.com";
    lab.admit(&[app]);
    lab.publish(set(&ca, app)).await;
    let pinned = lab
        .pins(|https| https.certificates.contains_key(&hostname(app)))
        .await;
    let pin = &pinned.certificates.get(&hostname(app)).unwrap();
    lab.serve(app, pin.fingerprint);
    lab.offers(|public| !public.offers.is_empty()).await;

    let certs = crate::ingress::certificate_dir(&lab.dir.path().join("data"));
    std::fs::remove_file(certs.join(&pin.certificate)).unwrap();
    lab.served
        .send_modify(|routes| routes.certificates = Some(BTreeMap::new()));
    lab.pins(|https| https.certificates.is_empty()).await;
    lab.offers(|public| public.offers.is_empty()).await;
    lab.shutdown.cancel();
}

#[tokio::test]
async fn a_retired_pair_stays_on_disk_while_caddy_a_restart_or_a_load_in_flight_may_name_it() {
    let ca = ca();
    let lab = Lab::new(&ca).await;
    let app = "app.example.com";
    lab.admit(&[app]);
    lab.publish(set(&ca, app)).await;
    let pinned = lab
        .pins(|https| https.certificates.contains_key(&hostname(app)))
        .await;
    let pin = pinned.certificates.get(&hostname(app)).unwrap().clone();
    let certs = crate::ingress::certificate_dir(&lab.data);
    let on_disk = || [&pin.certificate, &pin.key].map(|file| certs.join(file).exists());
    // Caddy loaded the pair and its restart file names it, but no handshake showed it yet.
    let named = BTreeSet::from([pin.certificate.clone(), pin.key.clone()]);
    lab.served.send_modify(|routes| {
        routes.certificates = Some(BTreeMap::new());
        routes.certificate_files = Some(named.clone());
    });

    lab.publish(clear(app)).await;
    lab.pins(|https| https.certificates.is_empty()).await;
    lab.looked().await;
    assert_eq!(
        on_disk(),
        [true; 2],
        "a render of the last pins may be in flight"
    );
    // A refused load keeps Caddy and its restart file on the cleared pair.
    lab.served
        .send_modify(|routes| routes.certificates = Some(BTreeMap::new()));
    lab.looked().await;
    assert_eq!(
        on_disk(),
        [true; 2],
        "Caddy may still name the cleared pair"
    );
    lab.served
        .send_modify(|routes| routes.certificate_files = None);
    lab.looked().await;
    assert_eq!(on_disk(), [true; 2], "nothing bounds what Caddy names");

    lab.served
        .send_modify(|routes| routes.certificate_files = Some(BTreeSet::new()));
    lab.looked().await;
    assert_eq!(on_disk(), [false; 2], "a load without it retires its files");
    lab.shutdown.cancel();
}

#[tokio::test]
async fn a_pair_handed_to_caddy_stays_on_disk_until_serving_answers_after_it_is_retired() {
    let ca = ca();
    let lab = Lab::new(&ca).await;
    let app = "app.example.com";
    lab.served.send_modify(|routes| {
        routes.certificates = Some(BTreeMap::new());
        routes.certificate_files = Some(BTreeSet::new());
    });
    lab.admit(&[app]);
    lab.publish(set(&ca, app)).await;
    let pinned = lab
        .pins(|https| https.certificates.contains_key(&hostname(app)))
        .await;
    let pin = pinned.certificates.get(&hostname(app)).unwrap().clone();
    let certs = crate::ingress::certificate_dir(&lab.data);
    let on_disk = || [&pin.certificate, &pin.key].map(|file| certs.join(file).exists());

    // Serving read the pin and has not answered since: its load may name the pair.
    lab.publish(clear(app)).await;
    lab.pins(|https| https.certificates.is_empty()).await;
    lab.looked().await;
    assert_eq!(on_disk(), [true; 2]);

    lab.served.send_modify(|routes| routes.count += 1);
    lab.looked().await;
    assert_eq!(on_disk(), [false; 2], "a later answer retires it");
    lab.shutdown.cancel();
}

#[tokio::test]
async fn a_server_without_the_role_reports_what_live_holders_offer_for_the_current_round() {
    let ca = ca();
    let lab = Lab::new(&ca).await;
    let app = "app.example.com";
    let mut me = lab.local.record().machine().unwrap().clone();
    me.accepts_ingress = false;
    let other = tempfile::tempdir().unwrap();
    let holder = founder(&other.path().join("record"), "holder")
        .record()
        .machine()
        .unwrap()
        .clone();
    let assign = |holds: bool| {
        let mut holder = holder.clone();
        holder.accepts_ingress = holds;
        lab.records.send_modify(|record| {
            Arc::make_mut(record).set_assignments_for_test(vec![me.clone(), holder]);
        });
    };
    let offer = |generation: u64, expires: u64| {
        let mut view = crate::owners::ViewedMachines::new(vec![me.clone(), holder.clone()], vec![]);
        let offers = [(
            name(app),
            Offer {
                generation,
                fingerprint: [7; 32],
                manual: false,
                expires: i64::try_from(expires).unwrap(),
            },
        )];
        view.announce_for_test(
            &holder,
            Public {
                offers: offers.into(),
                challenges: BTreeMap::new(),
            },
        );
        lab.views.send_replace(Some(Arc::new(view)));
    };
    let mut status = lab.certificates.status();
    let mut reports = async |want: CertificateAvailability| {
        tokio::time::timeout(
            Duration::from_secs(10),
            status.wait_for(|rows| {
                rows.iter()
                    .any(|row| row.hostname == name(app) && row.status == want)
            }),
        )
        .await
        .expect("the status settles")
        .unwrap();
    };
    assign(true);
    lab.admit(&[app]);
    reports(CertificateAvailability::Pending).await;

    offer(0, secs() + DAY);
    reports(CertificateAvailability::Available).await;
    offer(1, secs() + DAY);
    reports(CertificateAvailability::Pending).await;
    offer(0, secs() + DAY);
    reports(CertificateAvailability::Available).await;
    offer(0, secs() - 1);
    reports(CertificateAvailability::Pending).await;
    offer(0, secs() + DAY);
    reports(CertificateAvailability::Available).await;

    assign(false);
    reports(CertificateAvailability::Pending).await;
    assert!(
        lab.pins(|_| true).await.certificates.is_empty(),
        "status grants no pin"
    );
    lab.shutdown.cancel();
}

/// Sign on `lab` the policy `from` signed for `name`: its leaf at its revision.
async fn sign_like(lab: &Lab, from: &Lab, name: &CertificateHost) {
    let signed = from.local.record().certificate_policy(name).unwrap();
    let Declared::Set(fingerprint) = signed.state else {
        panic!("{name} has no signed leaf");
    };
    for step in 1..signed.revision {
        let other = (step % 2 == 0).then_some(CertificateFingerprint([0xaa; 32]));
        lab.local
            .set_certificate_policy(name.clone(), other)
            .await
            .unwrap();
    }
    lab.local
        .set_certificate_policy(name.clone(), Some(fingerprint))
        .await
        .unwrap();
    assert_eq!(
        lab.local
            .record()
            .certificate_policy(name)
            .unwrap()
            .revision,
        signed.revision
    );
    lab.refresh();
}

#[tokio::test]
async fn an_upload_reaches_every_other_holder_at_its_signed_round() {
    let cases = [
        (
            "an exact name, from a sender that restarted",
            "app.example.com",
            true,
            false,
            false,
        ),
        ("a wildcard", "*.example.com", false, false, false),
        (
            "a Set that settles a conflict",
            "app.example.com",
            false,
            true,
            false,
        ),
        (
            "a sender that learns the receiver holds the role only after refusing it",
            "app.example.com",
            false,
            false,
            true,
        ),
    ];
    for (why, uploaded, restart, conflict, late) in cases {
        let ca = ca();
        let app = "app.example.com";
        let [mut a, b] = Lab::cluster(&ca, ["a", "b"], |store| {
            if conflict && store.record().machine().unwrap().name.as_str() == "a" {
                for byte in [1, 2] {
                    concurrent_certificate_policy(
                        store,
                        name(uploaded),
                        Some(CertificateFingerprint([byte; 32])),
                    );
                }
            }
        })
        .await;
        if conflict {
            assert!(
                a.local
                    .record()
                    .certificate_policy(&name(uploaded))
                    .is_err(),
                "{why}: the policy conflicts"
            );
        }
        if !late {
            a.hear(&[&b]);
        }
        b.hear(&[&a]);
        a.admit(&[app]);
        a.publish(set(&ca, uploaded)).await;
        let fingerprint = a
            .pins(|https| https.certificates.contains_key(&hostname(app)))
            .await
            .certificates
            .get(&hostname(app))
            .unwrap()
            .fingerprint;
        a.serve(app, fingerprint);
        a.offers(|public| public.offers.contains_key(&name(uploaded)))
            .await;
        if restart {
            a.restart(None).await;
            a.admit(&[app]);
            a.offers(|public| public.offers.contains_key(&name(uploaded)))
                .await;
        }

        sign_like(&b, &a, &name(uploaded)).await;
        b.admit(&[app]);
        if late {
            let mut answered = a.answered.clone();
            tokio::time::timeout(
                Duration::from_secs(10),
                answered.wait_for(|count| *count > 0),
            )
            .await
            .expect("the receiver asks the sender")
            .unwrap();
            a.hear(&[&b]);
        }
        let pinned = b
            .pins(|https| https.certificates.contains_key(&hostname(app)))
            .await;
        assert_eq!(
            pinned.certificates.get(&hostname(app)).unwrap().fingerprint,
            fingerprint,
            "{why}: the other holder serves the uploaded leaf"
        );
        for lab in [a, b] {
            lab.shutdown.cancel();
            lab.router.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_holder_sends_only_a_pair_its_disk_still_holds() {
    let ca = ca();
    let app = "app.example.com";
    let [a, b] = Lab::cluster(&ca, ["a", "b"], |_| {}).await;
    a.hear(&[&b]);
    b.hear(&[&a]);
    a.admit(&[app]);
    a.publish(set(&ca, app)).await;
    let pin = a
        .pins(|https| https.certificates.contains_key(&hostname(app)))
        .await
        .certificates
        .get(&hostname(app))
        .unwrap()
        .clone();
    a.serve(app, pin.fingerprint);
    a.offers(|public| public.offers.contains_key(&name(app)))
        .await;
    // Caddy still confirms the pin, so A still offers the pair.
    std::fs::remove_file(crate::ingress::certificate_dir(&a.data).join(&pin.key)).unwrap();

    sign_like(&b, &a, &name(app)).await;
    b.admit(&[app]);
    let mut answered = a.answered.clone();
    tokio::time::timeout(
        Duration::from_secs(10),
        answered.wait_for(|count| *count > 0),
    )
    .await
    .expect("the receiver asks the sender")
    .unwrap();
    b.looked().await;
    assert!(b.pins(|_| true).await.certificates.is_empty());
    for lab in [a, b] {
        lab.shutdown.cancel();
        lab.router.shutdown().await.unwrap();
    }
}

/// A rolled-back release meets an index a newer one wrote. The daemon still starts, serves
/// no certificate, keeps nothing new and deletes nothing, and the files serve again once the
/// index reads.
#[tokio::test]
async fn a_held_index_this_release_cannot_read_is_left_alone_and_nothing_is_served() {
    let ca = ca();
    let mut lab = Lab::new(&ca).await;
    let app = "app.example.com";
    lab.admit(&[app]);
    lab.publish(set(&ca, app)).await;
    let pinned = lab
        .pins(|https| https.certificates.contains_key(&hostname(app)))
        .await;
    let pin = pinned.certificates.get(&hostname(app)).unwrap().clone();
    lab.serve(app, pin.fingerprint);
    lab.offers(|public| !public.offers.is_empty()).await;

    let data = lab.dir.path().join("data");
    let index = Index::path(&data.join("certificates"));
    let written = std::fs::read(&index).unwrap();
    let mut newer: serde_json::Value = serde_json::from_slice(&written).unwrap();
    let names = newer
        .get_mut("names")
        .and_then(serde_json::Value::as_object_mut);
    for pairs in names.unwrap().values_mut() {
        for kept in pairs.as_object_mut().unwrap().values_mut() {
            kept.as_object_mut()
                .unwrap()
                .insert("added_later".to_owned(), 1.into());
        }
    }
    let newer = serde_json::to_vec(&newer).unwrap();
    std::fs::write(&index, &newer).unwrap();
    let certs = crate::ingress::certificate_dir(&data);
    let files = |dir: &Path| {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let pairs = files(&certs);

    lab.restart(None).await;
    lab.admit(&[app, "other.example.com"]);
    let refused = lab
        .certificates
        .publish(lab.local.clone(), set(&ca, "other.example.com"))
        .await;
    assert!(refused.is_err(), "nothing new is kept over an unread index");
    let admitted = lab.certificates.https();
    assert!(admitted.borrow().https.certificates.is_empty());
    assert!(lab.public.borrow().offers.is_empty());
    assert_eq!(
        std::fs::read(&index).unwrap(),
        newer,
        "the index is untouched"
    );
    assert_eq!(files(&certs), pairs, "no pair is removed or added");

    std::fs::write(&index, &written).unwrap();
    lab.restart(None).await;
    lab.admit(&[app]);
    let pinned = lab
        .pins(|https| https.certificates.contains_key(&hostname(app)))
        .await;
    assert_eq!(pinned.certificates.get(&hostname(app)), Some(&pin));
    lab.shutdown.cancel();
}

/// An order that cannot even read its own record backs off instead of starting again at once.
#[tokio::test]
async fn an_order_that_fails_before_the_authority_waits_before_the_next() {
    let ca = ca();
    let mut lab = Lab::new(&ca).await;
    lab.restart(Some("https://127.0.0.1:9/directory".to_owned()))
        .await;
    let acme = lab.dir.path().join("data").join("acme");
    std::fs::create_dir_all(&acme).unwrap();
    std::fs::write(acme.join("attempts"), b"").unwrap();
    lab.admit(&["app.example.com"]);
    let mut status = lab.certificates.status();
    let backoff = tokio::time::timeout(
        Duration::from_secs(10),
        status.wait_for(|rows| rows.first().is_some_and(|row| row.backoff.is_some())),
    )
    .await
    .unwrap()
    .unwrap()
    .first()
    .unwrap()
    .backoff
    .clone()
    .unwrap();
    let next = chrono::DateTime::parse_from_rfc3339(&backoff.next_attempt_at).unwrap();
    assert!(
        next > chrono::Utc::now() && backoff.failures == 1,
        "the next order waits: {backoff:?}"
    );
    lab.shutdown.cancel();
}

/// The issuer's record is the only retry schedule. A Server started again reports the backoff
/// a refused probe left and the budget three starts spent, each with the time the next order
/// is due.
#[tokio::test]
async fn a_restart_reports_the_wait_the_attempt_record_holds() {
    let ca = ca();
    let mut lab = Lab::new(&ca).await;
    let records = lab.data.join("acme").join("attempts");
    std::fs::create_dir_all(&records).unwrap();
    let policy = CertificatePolicy::built_in(None);
    let at = |seconds: u64| {
        DateTime::<Utc>::from(UNIX_EPOCH + Duration::from_secs(seconds))
            .to_rfc3339_opts(SecondsFormat::Secs, true)
    };
    let now = secs();
    let refused = issuance_backoff(2, policy.backoff_base(), policy.backoff_cap()).as_secs();
    let cases = [
        (
            "a refused probe's backoff",
            serde_json::json!({
                "first_wanted": now - 600, "starts": [], "failures": 2,
                "last_failure": now - 10, "failure": "unreachable",
            }),
            CertificateBackoff {
                failure_kind: CertificateFailureKind::Unreachable,
                next_attempt_at: at(now - 10 + refused),
                failures: 2,
            },
        ),
        (
            "three starts in the last hour",
            serde_json::json!({
                "first_wanted": now - 600, "starts": [now - 300, now - 200, now - 100],
                "failures": 1, "last_failure": now - 100, "failure": "authority",
            }),
            CertificateBackoff {
                failure_kind: CertificateFailureKind::Authority,
                next_attempt_at: at(now - 300 + ATTEMPT_WINDOW.as_secs()),
                failures: 1,
            },
        ),
    ];
    for (why, record, backoff) in cases {
        std::fs::write(records.join("app.example.com.json"), record.to_string()).unwrap();
        lab.restart(Some("https://127.0.0.1:9/directory".to_owned()))
            .await;
        lab.admit(&["app.example.com"]);
        let mut status = lab.certificates.status();
        let row = tokio::time::timeout(
            Duration::from_secs(10),
            status.wait_for(|rows| rows.first().is_some_and(|row| row.backoff.is_some())),
        )
        .await
        .unwrap_or_else(|_| panic!("{why}: the row names the wait"))
        .unwrap()
        .first()
        .unwrap()
        .clone();
        assert_eq!(row.status, CertificateAvailability::Failure, "{why}");
        assert_eq!(row.backoff, Some(backoff), "{why}");
    }
    lab.shutdown.cancel();
}

/// A withdrawal an aborted round sends late never removes the answer of the round after it.
#[tokio::test]
async fn a_late_withdrawal_from_an_old_round_keeps_the_new_rounds_answer() {
    let dir = tempfile::tempdir().unwrap();
    let store = founder(&dir.path().join("record"), "edge");
    let record = store.record();
    let (mut service, _certificates) = Service::new(Config {
        data_dir: dir.path().join("data"),
        directory: None,
        roots_pem: None,
    })
    .unwrap();
    let host = hostname("app.example.com");
    let round = |generation| Target {
        name: name("app.example.com"),
        generation,
        binding: bound(generation),
        manual: None,
    };
    let answer = Challenge {
        token: "token".to_owned(),
        key_authorization: "token.key".to_owned(),
    };
    service
        .orders
        .insert(host.clone(), (round(2), tokio::spawn(async {})));
    let (done, _) = tokio::sync::oneshot::channel();
    service.event(
        record,
        Event::Challenge {
            host: host.clone(),
            target: round(2),
            answer: Some(answer.clone()),
            done,
        },
    );
    let (done, _) = tokio::sync::oneshot::channel();
    service.event(
        record,
        Event::Challenge {
            host: host.clone(),
            target: round(1),
            answer: None,
            done,
        },
    );
    assert_eq!(
        service.challenges.get(&host).map(|(_, answer)| answer),
        Some(&answer)
    );
}

/// A task's material is kept only in the round it started in, while that round is still
/// the name's signed policy, and only as the kind, leaf and generation that round names.
#[tokio::test]
async fn adopted_material_must_belong_to_the_round_and_the_round_must_still_hold() {
    let ca = ca();
    let host = name("app.example.com");
    let leaf = |ca: &Ca| match set(ca, host.as_str()).change {
        CertificateMaterialChange::Set {
            certificate_chain_pem,
            private_key_pem,
        } => (certificate_chain_pem, private_key_pem),
        CertificateMaterialChange::Clear => unreachable!(),
    };
    let (pinned_chain, pinned_key) = leaf(&ca);
    let (other_chain, other_key) = leaf(&ca);
    let trust = Trust::public().with_roots_pem(ca.pem.as_bytes()).unwrap();
    let material = |(chain, key): (&str, &str), source, generation| {
        Material::validate(
            chain.as_bytes(),
            key.as_bytes(),
            &Expect {
                host: &host,
                source,
                generation,
                fingerprint: None,
            },
            &trust,
            now(),
        )
        .unwrap()
    };
    let pinned = (pinned_chain.as_str(), pinned_key.as_str());
    let other = (other_chain.as_str(), other_key.as_str());
    let pin = material(pinned, Source::Manual, 1).fingerprint();

    let dir = tempfile::tempdir().unwrap();
    let acme_store = founder(&dir.path().join("acme"), "edge");
    let mut manual_store = founder(&dir.path().join("manual"), "edge");
    concurrent_certificate_policy(
        &mut manual_store,
        host.clone(),
        Some(CertificateFingerprint(pin.0)),
    );
    let signed = manual_store.record().certificate_policy(&host).unwrap();
    let (mut service, _certificates) = Service::new(Config {
        data_dir: dir.path().join("data"),
        directory: None,
        roots_pem: Some(ca.pem.into_bytes()),
    })
    .unwrap();
    let acme = |generation, binding| Target {
        name: host.clone(),
        generation,
        binding,
        manual: None,
    };
    let manual = |generation, fingerprint: [u8; 32]| Target {
        name: host.clone(),
        generation,
        binding: signed.binding,
        manual: Some(fingerprint),
    };
    let cases = [
        (
            "ACME material of the current round",
            &acme_store,
            acme(0, None),
            material(other, Source::Acme, 0),
            true,
        ),
        (
            "other changes at the same revision are another round",
            &acme_store,
            acme(0, bound(1)),
            material(other, Source::Acme, 0),
            false,
        ),
        (
            "a round the name is not in",
            &acme_store,
            acme(1, None),
            material(other, Source::Acme, 1),
            false,
        ),
        (
            "material from another round than the task's",
            &acme_store,
            acme(0, None),
            material(other, Source::Acme, 1),
            false,
        ),
        (
            "an upload where ACME holds the name",
            &acme_store,
            acme(0, None),
            material(other, Source::Manual, 0),
            false,
        ),
        (
            "the signed leaf",
            &manual_store,
            manual(signed.revision, pin.0),
            material(pinned, Source::Manual, signed.revision),
            true,
        ),
        (
            "the signed leaf held at another generation than the task's",
            &manual_store,
            manual(signed.revision, pin.0),
            material(pinned, Source::Manual, 0),
            false,
        ),
        (
            "a leaf the signed policy no longer names",
            &manual_store,
            manual(
                signed.revision,
                material(other, Source::Manual, 1).fingerprint().0,
            ),
            material(other, Source::Manual, signed.revision),
            false,
        ),
        (
            "ACME material of the signed leaf's round",
            &manual_store,
            manual(signed.revision, pin.0),
            material(pinned, Source::Acme, signed.revision),
            false,
        ),
    ];
    for (why, store, target, material, adopted) in cases {
        assert_eq!(
            service.adopt(store.record(), &target, &material).is_ok(),
            adopted,
            "{why}"
        );
    }
}

/// An ACME round's next turn was decided on that round and the material it held. A manual set
/// then a clear starts a new round, and losing the held certificate changes what is owed, so a
/// renewal turn or rank wait from before never holds the next order back.
#[test]
fn a_schedule_never_carries_across_a_new_round_or_lost_material() {
    let acme = |revision| Target {
        name: name("app.example.com"),
        generation: revision,
        binding: bound(revision),
        manual: None,
    };
    let held = Some(super::Validity {
        not_before: now() - Duration::from_secs(DAY),
        not_after: now() + Duration::from_secs(60 * DAY),
    });
    let decided = Ordering {
        target: acme(1),
        held,
    };
    let renew_due = now() + Duration::from_secs(30 * DAY);
    let note = Note {
        next: Some(renew_due),
        on: Some(decided.clone()),
        ..Note::default()
    };
    let cases = [
        (
            "the same round and material",
            decided.clone(),
            Some(renew_due),
        ),
        (
            "a clear after a manual set",
            Ordering {
                target: acme(3),
                held: None,
            },
            None,
        ),
        (
            "the held certificate is gone",
            Ordering {
                target: acme(1),
                held: None,
            },
            None,
        ),
    ];
    for (why, current, due) in cases {
        assert_eq!(note.due(&current), due, "{why}");
    }
    assert_eq!(
        Note {
            next: Some(renew_due),
            ..Note::default()
        }
        .due(&decided),
        None,
        "a time with no round decides nothing"
    );
}

#[path = "first_load.rs"]
mod first_load;
