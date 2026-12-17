use std::{
    collections::BTreeMap,
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
    time::Duration,
};

use ployz_core::resolve_certificate_policy;
use ployz_decide::issuance::issuance_step;
use ployz_testkit::fake_acme::{FakeCa, serve_http01};

use super::*;

fn machine(seed: &str) -> MachineId {
    MachineId::parse(seed.repeat(32)).unwrap()
}

fn host(name: &str) -> IngressHost {
    IngressHost::parse(name).unwrap()
}

fn cert(name: &str) -> ployz_core::CertificateHost {
    ployz_core::CertificateHost::from(host(name))
}

fn nth(
    name: &ployz_core::CertificateHost,
    holders: &BTreeSet<MachineId>,
    rank: usize,
) -> MachineId {
    ranked(name, holders).get(rank).copied().unwrap()
}

fn holders() -> BTreeSet<MachineId> {
    ["a", "b", "c", "d"].into_iter().map(machine).collect()
}

fn policy(directory: Option<String>) -> CertificatePolicy {
    resolve_certificate_policy(
        Some(r#"{"probe_timeout":1}"#),
        &CertificatePolicy::built_in(directory),
    )
    .unwrap()
}

/// The record is bytes a later release reads: its field names stay, and a record that does
/// not parse is an error rather than an empty budget.
#[test]
fn the_attempt_record_survives_a_restart_and_a_damaged_one_never_resets_it() {
    let dir = tempfile::tempdir().unwrap();
    let name = host("app.example.com");
    assert_eq!(
        attempts::load(dir.path(), &name).unwrap(),
        Attempts::default()
    );
    let file = dir.path().join("app.example.com.json");
    std::fs::write(
        &file,
        br#"{"first_wanted":10,"starts":[20,30,40],"failures":2,"last_failure":40}"#,
    )
    .unwrap();
    let loaded = attempts::load(dir.path(), &name).unwrap();
    assert_eq!(loaded.starts().len(), ATTEMPT_BUDGET);
    assert_eq!(loaded.failures(), 2);
    attempts::save(dir.path(), &name, &loaded).unwrap();
    assert_eq!(attempts::load(dir.path(), &name).unwrap(), loaded);
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    std::fs::write(&file, b"{\"starts\":").unwrap();
    assert!(attempts::load(dir.path(), &name).is_err());
}

/// Publishes into answers the fake HTTP-01 server reads, when `serve` is set.
struct Proxy {
    answers: Arc<Mutex<BTreeMap<String, String>>>,
    /// What the probe finds, `None` for a refusal.
    endpoints: Option<Vec<SocketAddr>>,
    serve: bool,
    /// What `current` reads once a challenge is published.
    after_publish: Current,
    published: Mutex<Vec<Challenge>>,
    withdrawn: Mutex<Vec<Challenge>>,
    adopted: Mutex<Option<Issued>>,
}

impl Proxy {
    fn new(answers: Arc<Mutex<BTreeMap<String, String>>>, endpoints: &[SocketAddr]) -> Self {
        Self {
            answers,
            endpoints: Some(endpoints.to_vec()),
            serve: true,
            after_publish: Current::Wanted(None),
            published: Mutex::default(),
            withdrawn: Mutex::default(),
            adopted: Mutex::default(),
        }
    }
}

impl Hooks for Proxy {
    async fn endpoints(&self, _: &IngressHost) -> Result<Vec<SocketAddr>, Error> {
        self.endpoints.clone().ok_or_else(|| Error::Refused {
            kind: CertificateFailureKind::Authority,
            reason: "refused".to_owned(),
        })
    }

    async fn publish(&self, _: &IngressHost, challenge: &Challenge) -> Result<(), Error> {
        if self.serve {
            self.answers.lock().unwrap().insert(
                challenge.token().to_owned(),
                challenge.key_authorization().to_owned(),
            );
        }
        self.published.lock().unwrap().push(challenge.clone());
        Ok(())
    }

    async fn withdraw(&self, _: &IngressHost, challenge: &Challenge) {
        self.answers.lock().unwrap().remove(challenge.token());
        self.withdrawn.lock().unwrap().push(challenge.clone());
    }

    async fn current(&self, _: &IngressHost) -> Current {
        if self.published.lock().unwrap().is_empty() {
            Current::Wanted(None)
        } else {
            self.after_publish
        }
    }

    async fn adopt(&self, _: &IngressHost, issued: Issued) -> Result<(), Error> {
        *self.adopted.lock().unwrap() = Some(issued);
        Ok(())
    }
}

struct Lab {
    ca: FakeCa,
    answers: Arc<Mutex<BTreeMap<String, String>>>,
    port: u16,
    _stop: tokio::sync::oneshot::Sender<()>,
    dir: tempfile::TempDir,
    host: IngressHost,
}

impl Lab {
    async fn new() -> Self {
        let ca = FakeCa::bind("127.0.0.1:0").await.unwrap();
        let answers = Arc::default();
        let (stop, port) = serve_http01(Arc::clone(&answers));
        ca.set_validation("127.0.0.1", port);
        Self {
            ca,
            answers,
            port,
            _stop: stop,
            dir: tempfile::tempdir().unwrap(),
            host: host("app.example.com"),
        }
    }

    fn issuer(&self, me: MachineId) -> Issuer {
        Issuer::new(me, self.dir.path().to_owned(), AcmeRoots::default())
    }

    fn first(&self) -> MachineId {
        nth(&cert(self.host.as_str()), &holders(), 0)
    }

    async fn attempt(&self, issuer: &Issuer, proxy: &Proxy) -> Result<Step, Error> {
        issuer
            .attempt(
                &policy(Some(self.ca.directory_url())),
                &self.host,
                &holders(),
                proxy,
            )
            .await
    }

    fn endpoint(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.port))
    }

    fn attempts(&self) -> Attempts {
        attempts::load(&self.dir.path().join("attempts"), &self.host).unwrap()
    }

    /// Moves the record's note back by `by`, as if that much time had passed since.
    fn age(&self, by: Duration) {
        let mut record = serde_json::to_value(self.attempts()).unwrap();
        let since = record.get_mut("first_wanted").unwrap();
        *since = (since.as_u64().unwrap() - by.as_secs()).into();
        let aged = serde_json::from_value(record).unwrap();
        attempts::save(&self.dir.path().join("attempts"), &self.host, &aged).unwrap();
    }
}

#[tokio::test]
async fn the_first_rank_orders_once_every_proxy_serves_the_challenge_and_adopts_its_key() {
    let lab = Lab::new().await;
    let proxy = Proxy::new(Arc::clone(&lab.answers), &[lab.endpoint()]);
    let step = lab.attempt(&lab.issuer(lab.first()), &proxy).await.unwrap();

    let adopted = proxy.adopted.lock().unwrap().take().expect("adopted");
    assert_eq!(
        step,
        Step::Adopted {
            fingerprint: adopted.fingerprint
        }
    );
    let check = rcgen::KeyPair::from_pem(&adopted.key).unwrap();
    assert!(order::issued(&lab.host, adopted.chain.clone(), &check, SystemTime::now()).is_ok());
    assert!(!format!("{adopted:?}").contains("PRIVATE"));
    assert_eq!(
        *proxy.withdrawn.lock().unwrap(),
        *proxy.published.lock().unwrap()
    );
    assert!(lab.answers.lock().unwrap().is_empty());
    assert_eq!(lab.ca.ordered(), ["app.example.com"]);
    let attempts = lab.attempts();
    assert_eq!((attempts.failures(), attempts.starts().len()), (0, 1));
    assert_eq!(attempts.first_wanted(), None);
    let account = lab.dir.path().join("account.json");
    assert_eq!(
        std::fs::metadata(account).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[tokio::test]
async fn a_lower_rank_leaves_a_fresh_hostname_to_the_first_and_tells_the_authority_nothing() {
    let lab = Lab::new().await;
    let proxy = Proxy::new(Arc::clone(&lab.answers), &[lab.endpoint()]);
    let second = nth(&cert(lab.host.as_str()), &holders(), 1);
    let step = lab.attempt(&lab.issuer(second), &proxy).await.unwrap();
    assert!(
        matches!(
            step,
            Step::Decided(Decision::Wait {
                why: Wait::Rank,
                ..
            })
        ),
        "{step:?}"
    );
    assert!(lab.ca.ordered().is_empty());
}

/// With rank 0 gone, rank 1 waits one step from the first turn that wanted the hostname, not
/// from each turn, then orders. The hostname leaving clears the note though no turn read it
/// gone, so its return waits the step again and then orders.
#[tokio::test]
async fn rank_1_rescues_a_hostname_rank_0_never_orders_and_again_when_it_returns() {
    let lab = Lab::new().await;
    let proxy = Proxy::new(Arc::clone(&lab.answers), &[lab.endpoint()]);
    let issuer = lab.issuer(nth(&cert(lab.host.as_str()), &holders(), 1));
    let step = issuance_step(&policy(None));
    let rank_wait = |stepped: Result<Step, Error>| match stepped {
        Ok(Step::Decided(Decision::Wait {
            until,
            why: Wait::Rank,
        })) => until,
        other => panic!("rank 1 waits its turn: {other:?}"),
    };

    let until = rank_wait(lab.attempt(&issuer, &proxy).await);
    let noted = lab.attempts().first_wanted();
    assert_eq!(noted.map(|noted| noted + step), Some(until));
    lab.age(Duration::from_secs(1));
    assert_eq!(
        rank_wait(lab.attempt(&issuer, &proxy).await),
        until - Duration::from_secs(1),
        "a later turn keeps the first note"
    );

    issuer.forget(|_| false);
    assert_eq!(lab.attempts().first_wanted(), None, "the hostname left");
    let _ = rank_wait(lab.attempt(&issuer, &proxy).await);
    assert!(lab.ca.ordered().is_empty());
    lab.age(step);
    let stepped = lab.attempt(&issuer, &proxy).await.unwrap();
    assert!(matches!(stepped, Step::Adopted { .. }), "{stepped:?}");
    assert_eq!(lab.ca.ordered(), ["app.example.com"]);
}

/// A probe that refuses the hostname skips the order before the authority hears of it, so it
/// spends nothing of the budget and holds no backoff.
#[tokio::test]
async fn an_order_the_probe_refuses_costs_no_start() {
    let lab = Lab::new().await;
    let mut proxy = Proxy::new(Arc::clone(&lab.answers), &[lab.endpoint()]);
    proxy.endpoints = None;
    let issuer = lab.issuer(lab.first());
    for _ in 0..=ATTEMPT_BUDGET {
        let error = lab.attempt(&issuer, &proxy).await.unwrap_err();
        assert!(matches!(error, Error::Refused { .. }), "{error:?}");
    }
    let attempts = lab.attempts();
    assert_eq!((attempts.starts().len(), attempts.failures()), (0, 0));
    assert!(lab.ca.ordered().is_empty());
}

#[tokio::test]
async fn a_challenge_one_proxy_does_not_serve_never_goes_to_the_authority() {
    let lab = Lab::new().await;
    let (_stop, silent) = serve_http01(Arc::default());
    let endpoints = [lab.endpoint(), SocketAddr::from(([127, 0, 0, 1], silent))];
    let proxy = Proxy::new(Arc::clone(&lab.answers), &endpoints);
    let issuer = lab.issuer(lab.first());

    let error = lab.attempt(&issuer, &proxy).await.unwrap_err();
    assert!(matches!(error, Error::ChallengeNotServed), "{error:?}");
    assert_eq!(
        *proxy.withdrawn.lock().unwrap(),
        *proxy.published.lock().unwrap()
    );
    assert!(proxy.adopted.lock().unwrap().is_none());
    assert_eq!(lab.attempts().failures(), 1);

    let again = lab.attempt(&issuer, &proxy).await.unwrap();
    assert!(
        matches!(
            again,
            Step::Decided(Decision::Wait {
                why: Wait::Backoff,
                ..
            })
        ),
        "{again:?}"
    );
}

/// The hostname leaving, or a peer's certificate arriving before this Machine's renewal turn,
/// while the challenge is presented ends the order before the authority validates.
#[tokio::test]
async fn an_order_no_longer_owed_while_presenting_is_abandoned_before_validation() {
    let now = SystemTime::now();
    let peer = Validity {
        not_before: now - Duration::from_secs(60),
        not_after: now + Duration::from_secs(90 * 86_400),
    };
    for after_publish in [Current::NotWanted, Current::Wanted(Some(peer))] {
        let lab = Lab::new().await;
        let mut proxy = Proxy::new(Arc::clone(&lab.answers), &[lab.endpoint()]);
        proxy.after_publish = after_publish;
        let step = lab.attempt(&lab.issuer(lab.first()), &proxy).await.unwrap();
        assert_eq!(step, Step::Abandoned, "{after_publish:?}");
        assert_eq!(proxy.withdrawn.lock().unwrap().len(), 1);
        assert!(proxy.adopted.lock().unwrap().is_none());
        let attempts = lab.attempts();
        assert_eq!((attempts.failures(), attempts.starts().len()), (0, 1));
        assert_eq!(
            attempts.first_wanted(),
            None,
            "a later need waits the rank delay again"
        );
    }
}

#[tokio::test]
async fn no_proxy_endpoint_is_no_proof() {
    let lab = Lab::new().await;
    let proxy = Proxy::new(Arc::clone(&lab.answers), &[]);
    let error = lab
        .attempt(&lab.issuer(lab.first()), &proxy)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::ChallengeNotServed), "{error:?}");
}

#[test]
fn a_challenge_token_cannot_leave_the_challenge_path() {
    assert!(Challenge::new("tok_en-1".into(), "tok_en-1.thumb".into()).is_ok());
    for (token, key_authorization) in [
        ("../x", "../x.thumb"),
        ("tok", "other.thumb"),
        ("tok", "tok."),
        ("", ".thumb"),
    ] {
        assert!(
            Challenge::new(token.into(), key_authorization.into()).is_err(),
            "{token}"
        );
    }
}

#[test]
fn the_directory_comes_from_the_environment_or_lets_encrypt() {
    assert_eq!(directory_from_env(Some("")), None);
    assert_eq!(
        directory_from_env(Some("http://127.0.0.1:14000/dir")).as_deref(),
        Some("http://127.0.0.1:14000/dir")
    );
    assert_eq!(
        directory_from_env(None).as_deref(),
        Some("https://acme-v02.api.letsencrypt.org/directory")
    );
}

#[test]
fn acme_roots_come_from_pem_and_refuse_an_empty_bundle() {
    let (pem, _) = ployz_testkit::fake_acme::self_signed_material(
        "ca.test",
        SystemTime::now(),
        SystemTime::now() + Duration::from_secs(3600),
    );
    assert!(AcmeRoots::from_pem(pem.as_bytes()).is_ok());
    assert!(AcmeRoots::from_pem(b"").is_err());
}
