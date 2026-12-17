use std::{
    collections::BTreeMap,
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
    time::Duration,
};

use ployz_core::resolve_certificate_policy;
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
    serve: bool,
    /// What `current` reads once a challenge is published.
    after_publish: Current,
    published: Mutex<Vec<Challenge>>,
    withdrawn: Mutex<Vec<Challenge>>,
    adopted: Mutex<Option<Issued>>,
}

impl Proxy {
    fn new(answers: Arc<Mutex<BTreeMap<String, String>>>) -> Self {
        Self {
            answers,
            serve: true,
            after_publish: Current::Wanted(None),
            published: Mutex::default(),
            withdrawn: Mutex::default(),
            adopted: Mutex::default(),
        }
    }
}

impl Hooks for Proxy {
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
        Issuer {
            me,
            dir: self.dir.path().to_owned(),
            roots: AcmeRoots::default(),
        }
    }

    fn first(&self) -> MachineId {
        nth(&cert(self.host.as_str()), &holders(), 0)
    }

    async fn attempt(
        &self,
        me: MachineId,
        endpoints: &[SocketAddr],
        proxy: &Proxy,
    ) -> Result<Step, Error> {
        self.issuer(me)
            .attempt(
                &policy(Some(self.ca.directory_url())),
                &self.host,
                &holders(),
                endpoints,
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
}

#[tokio::test]
async fn the_first_rank_orders_once_every_proxy_serves_the_challenge_and_adopts_its_key() {
    let lab = Lab::new().await;
    let proxy = Proxy::new(Arc::clone(&lab.answers));
    let step = lab
        .attempt(lab.first(), &[lab.endpoint()], &proxy)
        .await
        .unwrap();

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
    let proxy = Proxy::new(Arc::clone(&lab.answers));
    let second = nth(&cert(lab.host.as_str()), &holders(), 1);
    let step = lab
        .attempt(second, &[lab.endpoint()], &proxy)
        .await
        .unwrap();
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

#[tokio::test]
async fn a_challenge_one_proxy_does_not_serve_never_goes_to_the_authority() {
    let lab = Lab::new().await;
    let proxy = Proxy::new(Arc::clone(&lab.answers));
    let (_stop, silent) = serve_http01(Arc::default());
    let endpoints = [lab.endpoint(), SocketAddr::from(([127, 0, 0, 1], silent))];

    let error = lab
        .attempt(lab.first(), &endpoints, &proxy)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::ChallengeNotServed), "{error:?}");
    assert_eq!(
        *proxy.withdrawn.lock().unwrap(),
        *proxy.published.lock().unwrap()
    );
    assert!(proxy.adopted.lock().unwrap().is_none());
    assert_eq!(lab.attempts().failures(), 1);

    let again = lab.attempt(lab.first(), &endpoints, &proxy).await.unwrap();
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
        let mut proxy = Proxy::new(Arc::clone(&lab.answers));
        proxy.after_publish = after_publish;
        let step = lab
            .attempt(lab.first(), &[lab.endpoint()], &proxy)
            .await
            .unwrap();
        assert_eq!(step, Step::Abandoned, "{after_publish:?}");
        assert_eq!(proxy.withdrawn.lock().unwrap().len(), 1);
        assert!(proxy.adopted.lock().unwrap().is_none());
        let attempts = lab.attempts();
        assert_eq!((attempts.failures(), attempts.starts().len()), (0, 1));
    }
}

#[tokio::test]
async fn no_proxy_endpoint_is_no_proof() {
    let lab = Lab::new().await;
    let proxy = Proxy::new(Arc::clone(&lab.answers));
    let error = lab.attempt(lab.first(), &[], &proxy).await.unwrap_err();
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
