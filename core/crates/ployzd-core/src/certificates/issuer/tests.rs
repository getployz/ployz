use std::{
    collections::BTreeMap,
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
    time::{Duration, UNIX_EPOCH},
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

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn decide_at(
    me: &MachineId,
    held: Option<Validity>,
    attempts: &Attempts,
    now: SystemTime,
) -> Decision {
    let host = host("app.example.com");
    let holders = holders();
    let policy = policy(None);
    decide(&Facts {
        host: &host,
        holders: &holders,
        me,
        held,
        attempts,
        now,
        policy: &policy,
    })
}

fn wanted_since(since: SystemTime) -> Attempts {
    let mut attempts = Attempts::default();
    attempts.wanted(since);
    attempts
}

#[test]
fn every_machine_ranks_the_holders_alike_and_hostnames_spread() {
    let all = holders();
    let order = ranked(&cert("app.example.com"), &all);
    assert_eq!(order.len(), all.len());
    let without = |gone: &MachineId| {
        let mut fewer = all.clone();
        fewer.remove(gone);
        ranked(&cert("app.example.com"), &fewer)
    };
    for gone in &all {
        let rest: Vec<_> = order.iter().filter(|id| *id != gone).copied().collect();
        assert_eq!(without(gone), rest, "losing {gone} reorders no one else");
    }
    let firsts: BTreeSet<_> = (0..32)
        .map(|n| nth(&cert(&format!("h{n}.example.com")), &all, 0))
        .collect();
    assert!(firsts.len() > 1, "one Machine is first for every hostname");
}

#[test]
fn a_machine_outside_the_role_never_orders() {
    assert_eq!(
        decide_at(&machine("e"), None, &Attempts::default(), at(1_000_000)),
        Decision::NotHolder
    );
}

#[test]
fn a_first_order_waits_a_step_per_rank_from_when_it_was_first_wanted() {
    let since = at(1_000_000);
    let attempts = wanted_since(since);
    let step = issuance_step(&policy(None));
    for (rank, me) in ranked(&cert("app.example.com"), &holders())
        .iter()
        .enumerate()
    {
        let turn = since + step * u32::try_from(rank).unwrap();
        if rank > 0 {
            assert_eq!(
                decide_at(me, None, &attempts, turn - Duration::from_secs(1)),
                Decision::Wait {
                    until: turn,
                    why: Wait::Rank
                },
                "rank {rank}"
            );
        }
        assert_eq!(
            decide_at(me, None, &attempts, turn),
            Decision::Order,
            "rank {rank}"
        );
    }
}

#[test]
fn every_rank_gets_a_renewal_turn_before_expiry_while_the_old_certificate_serves() {
    let held = Validity {
        not_before: at(0),
        not_after: at(90 * 86_400),
    };
    let mut last = at(0);
    for (rank, me) in ranked(&cert("app.example.com"), &holders())
        .iter()
        .enumerate()
    {
        let Decision::Issued { renew_due } = decide_at(me, Some(held), &Attempts::default(), at(1))
        else {
            panic!("rank {rank} renews at once");
        };
        assert!(
            last < renew_due && renew_due < held.not_after,
            "rank {rank}"
        );
        assert_eq!(
            decide_at(me, Some(held), &Attempts::default(), renew_due),
            Decision::Order,
            "rank {rank} renews while its usable certificate still serves"
        );
        last = renew_due;
    }
    let expired = decide_at(
        &nth(&cert("app.example.com"), &holders(), 0),
        Some(held),
        &Attempts::default(),
        held.not_after,
    );
    assert_eq!(
        expired,
        Decision::Order,
        "expired material is nothing usable"
    );
}

#[test]
fn local_backoff_budget_and_clock_hold_an_order_that_is_due() {
    let first = nth(&cert("app.example.com"), &holders(), 0);
    let now = at(1_000_000);
    let base = policy(None).backoff_base();

    let mut failed = Attempts::default();
    failed.started(now);
    failed.failed(now);
    assert_eq!(
        decide_at(&first, None, &failed, now + Duration::from_secs(1)),
        Decision::Wait {
            until: now + base,
            why: Wait::Backoff
        }
    );
    assert_eq!(
        decide_at(&first, None, &failed, now + base),
        Decision::Order
    );

    let mut spent = Attempts::default();
    for minute in 0..u64::try_from(ATTEMPT_BUDGET).unwrap() {
        spent.started(now + Duration::from_secs(minute * 60));
    }
    assert_eq!(
        decide_at(&first, None, &spent, now + Duration::from_secs(600)),
        Decision::Wait {
            until: now + ATTEMPT_WINDOW,
            why: Wait::Budget
        }
    );
    assert_eq!(
        decide_at(&first, None, &spent, now + ATTEMPT_WINDOW),
        Decision::Order
    );

    let mut ahead = Attempts::default();
    ahead.started(now);
    assert_eq!(
        decide_at(&first, None, &ahead, now - Duration::from_secs(3600)),
        Decision::Wait {
            until: now,
            why: Wait::ClockBehind
        }
    );
}

#[test]
fn a_started_order_counts_after_a_restart_and_a_damaged_record_never_resets_it() {
    let dir = tempfile::tempdir().unwrap();
    let name = host("app.example.com");
    let now = at(1_000_000);
    let mut attempts = Attempts::load(dir.path(), &name).unwrap();
    assert_eq!(attempts, Attempts::default());
    for _ in 0..ATTEMPT_BUDGET {
        attempts.started(now);
    }
    attempts.save(dir.path(), &name).unwrap();
    let restarted = Attempts::load(dir.path(), &name).unwrap();
    assert_eq!(
        decide_at(
            &nth(&cert(name.as_str()), &holders(), 0),
            None,
            &restarted,
            now
        ),
        Decision::Wait {
            until: now + ATTEMPT_WINDOW,
            why: Wait::Budget
        }
    );
    std::fs::write(dir.path().join("app.example.com.json"), b"{\"starts\":").unwrap();
    assert!(Attempts::load(dir.path(), &name).is_err());
}

/// Publishes into answers the fake HTTP-01 server reads, when `serve` is set.
struct Proxy {
    answers: Arc<Mutex<BTreeMap<String, String>>>,
    serve: bool,
    wanted_after_publish: bool,
    published: Mutex<Vec<Challenge>>,
    withdrawn: Mutex<Vec<Challenge>>,
    adopted: Mutex<Option<Issued>>,
}

impl Proxy {
    fn new(answers: Arc<Mutex<BTreeMap<String, String>>>) -> Self {
        Self {
            answers,
            serve: true,
            wanted_after_publish: true,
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
        if self.wanted_after_publish || self.published.lock().unwrap().is_empty() {
            Current::Wanted(None)
        } else {
            Current::NotWanted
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
        Attempts::load(&self.dir.path().join("attempts"), &self.host).unwrap()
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

#[tokio::test]
async fn a_hostname_dropped_while_presenting_is_abandoned_before_validation() {
    let lab = Lab::new().await;
    let mut proxy = Proxy::new(Arc::clone(&lab.answers));
    proxy.wanted_after_publish = false;
    let step = lab
        .attempt(lab.first(), &[lab.endpoint()], &proxy)
        .await
        .unwrap();
    assert_eq!(step, Step::Abandoned);
    assert_eq!(proxy.withdrawn.lock().unwrap().len(), 1);
    assert!(proxy.adopted.lock().unwrap().is_none());
    let attempts = lab.attempts();
    assert_eq!((attempts.failures(), attempts.starts().len()), (0, 1));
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
