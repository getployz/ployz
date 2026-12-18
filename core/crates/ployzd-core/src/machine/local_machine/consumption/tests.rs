use super::*;
use futures_util::FutureExt as _;
use ployz_core::authority::StepDigest;
use std::sync::mpsc as std_mpsc;

#[tokio::test]
async fn an_unreadable_record_refuses_rather_than_forgetting() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE_NAME), [b'{'; 4096]).unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    let machine = ployz_core::MachineId::parse("1".repeat(32)).unwrap();
    assert!(matches!(
        log.require_unused_join(machine).await,
        Err(Error::JoinRecord(_))
    ));
}

fn copy_step(index: u32, window: CopyWindow, body: &str) -> CopyVerified {
    use ployz_core::{
        BirthNonce, DockerVolumeName, MachineId, Namespace, OperationId, SnapshotGuid, VolumeBirth,
        VolumeOrigin,
        authority::{CopyStep, Signer, SignerKey},
    };
    let app = Namespace::parse("app").unwrap();
    let source = DockerVolumeName::parse("app_vol-data").unwrap();
    let made_at = Timestamp::from_millis(1_000_000).unwrap();
    CopyVerified {
        step: CopyStep {
            cluster: SealingPublicKey::from_bytes([5; 32]),
            namespace: app.clone(),
            proposal: ProposalRef {
                operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
                index,
            },
            signer: SignerKey::Device(Signer::from_seed(&[1; 32]).public().into()),
            machine: MachineId::parse("a".repeat(32)).unwrap(),
            origin: VolumeOrigin::legacy(&source),
            source,
            point: SnapshotGuid::new(42),
            taken_at: made_at,
            into: DockerVolumeName::parse("app_vol-data2").unwrap(),
            birth: VolumeBirth {
                namespace: app,
                name: "data2".to_owned(),
                made_at,
                nonce: BirthNonce::from_bytes([3; 16]),
                adopts: None,
                first_on: None,
                restored: false,
            },
            backup: None,
        },
        digest: StepDigest::of(body),
        window,
        closes: made_at,
    }
}

/// A step taken inside its window is taken again after a restart whatever its window, so a
/// resend can finish its copy; another step at its place, or a new step past its window,
/// is refused.
#[tokio::test]
async fn a_copy_step_is_taken_once_and_kept_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    log.take_copy(&copy_step(0, CopyWindow::Open, "a"))
        .await
        .unwrap();
    log.close();

    let restarted = ConsumptionLog::spawn(dir.path()).unwrap();
    restarted
        .take_copy(&copy_step(0, CopyWindow::Closed, "a"))
        .await
        .unwrap();
    assert!(matches!(
        restarted
            .take_copy(&copy_step(0, CopyWindow::Open, "b"))
            .await,
        Err(Error::CopyRefused(AuthorityRefusal::Mismatch {
            field: MismatchField::Step
        }))
    ));
    assert!(matches!(
        restarted
            .take_copy(&copy_step(1, CopyWindow::Closed, "c"))
            .await,
        Err(Error::CopyRefused(AuthorityRefusal::Expired))
    ));
}

/// A closed preview's hook entries leave the record, so it grows with the previews still
/// open rather than every preview a rule ever ran. Another preview's entries and the
/// Closed mark stay, and the preview still refuses a create after a restart.
#[tokio::test]
async fn a_closed_previews_hook_entries_leave_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    let rule = RuleId::from_bytes([7; 16]);
    let [closing, open] = ["0000aaaa", "0000bbbb"]
        .map(|nonce| Namespace::parse(format!("pv-{}-00000000-{nonce}", "7".repeat(16))).unwrap());
    let web = ServiceName::parse("web").unwrap();
    for preview in [&closing, &open] {
        log.open_preview(preview).await.unwrap().unwrap();
        let place = rule_service_key((rule, Some(preview)), &web);
        log.run(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                tx.execute(
                    "INSERT INTO rule_hooks (place, generation, commit_sha, slot, made)
                     VALUES (?1, 1, ?2, ?3, 1)",
                    params![
                        place,
                        json(&ployz_core::authority::CommitSha::parse(&"a".repeat(40)).unwrap())?,
                        ployz_core::CreationKey::for_move(
                            &ployz_core::ContainerId::parse("c".repeat(64)).unwrap(),
                            uuid::Uuid::nil(),
                        )
                        .as_str(),
                    ],
                )?;
                Ok(Commit(()))
            })
        })
        .await
        .unwrap()
        .unwrap();
    }

    log.begin_close(&closing).await.unwrap().unwrap();
    log.finish_close(&closing).await.unwrap();

    let hooks: Vec<String> = log
        .run(|log| {
            log.read(Error::ApprovalRecord, |tx| {
                tx.prepare("SELECT place FROM rule_hooks")?
                    .query_map([], |row| row.get(0))?
                    .collect()
            })
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(hooks, [rule_service_key((rule, Some(&open)), &web)]);
    log.close();
    let restarted = ConsumptionLog::spawn(dir.path()).unwrap();
    assert_eq!(
        restarted.open_preview(&closing).await.unwrap(),
        Err(closed(&closing))
    );
}

/// A creation admitted under one approval, whose image's hook place that approval took
/// already, is refused as superseded once a newer approval of the rule reached this
/// Machine, not as a hook that already ran.
#[tokio::test]
async fn a_registry_hook_under_an_older_approval_says_a_newer_one_replaced_it() {
    use ployz_core::authority::{
        AutoDeployRule, RegistryPin, RegistrySource, RuleId, RuleSource, SignerKey,
    };
    let dir = tempfile::tempdir().unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    let rule = RuleId::from_bytes([0x11; 16]);
    let service = ServiceName::parse("web").unwrap();
    let source = RegistrySource {
        host: "ghcr.io".to_owned(),
        repository: "acme/web".to_owned(),
    };
    let pin = RegistryPin {
        source: source.clone(),
        digest: ployz_core::ImageDigest::parse(format!("sha256:{}", "a".repeat(64))).unwrap(),
    };
    let slot = |key: &str| ployz_core::CreationKey::try_from(key.to_owned()).unwrap();
    log.consume_registry_hook((rule, 2), &service, &pin, &slot("k1"), Error::DeployRefused)
        .await
        .unwrap();
    // Generation 3 reaches this Machine through another Service's creation.
    let newer = AutoDeployRule {
        cluster: ployz_core::SealingPublicKey::from_bytes([3; 32]),
        rule,
        generation: 3,
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        machines: Vec::new(),
        source: RuleSource::Registry(source),
        services: Vec::new(),
        issued_at: Timestamp::from_millis(1_800_000_000_000).unwrap(),
        ended: false,
        signer: SignerKey::Device(ployz_core::DeviceKey::from_bytes([1; 32])),
        proposal: None,
        preview: None,
    };
    log.mark_rule(&newer, Admit::Record, Error::DeployRefused)
        .await
        .unwrap();

    let older = log
        .consume_registry_hook((rule, 2), &service, &pin, &slot("k2"), Error::DeployRefused)
        .await;
    assert!(
        matches!(
            older,
            Err(Error::DeployRefused(AuthorityRefusal::Mismatch {
                field: MismatchField::Generation
            }))
        ),
        "{older:?}"
    );
}

#[tokio::test]
async fn an_end_beats_a_live_rule_at_the_same_generation() {
    use ployz_core::authority::{AutoDeployRule, RegistrySource, RuleId, RuleSource, SignerKey};
    let at = |ended, repository: &str| AutoDeployRule {
        cluster: ployz_core::SealingPublicKey::from_bytes([3; 32]),
        rule: RuleId::from_bytes([0x11; 16]),
        generation: 3,
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        machines: Vec::new(),
        source: RuleSource::Registry(RegistrySource {
            host: "ghcr.io".to_owned(),
            repository: repository.to_owned(),
        }),
        services: Vec::new(),
        issued_at: Timestamp::from_millis(1_800_000_000_000).unwrap(),
        ended,
        signer: SignerKey::Device(ployz_core::DeviceKey::from_bytes([1; 32])),
        proposal: None,
        preview: None,
    };
    let superseded = |result: Result<(), Error>| {
        matches!(
            result,
            Err(Error::DeployRefused(AuthorityRefusal::Mismatch {
                field: MismatchField::Generation
            }))
        )
    };
    for live_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let log = ConsumptionLog::spawn(dir.path()).unwrap();
        let (refresh, revoke) = (at(false, "acme/api"), at(true, "acme/web"));
        if live_first {
            log.mark_rule(&refresh, Admit::Record, Error::DeployRefused)
                .await
                .unwrap();
        }
        log.mark_rule(&revoke, Admit::Record, Error::DeployRefused)
            .await
            .unwrap();
        let replayed = log
            .mark_rule(&refresh, Admit::Record, Error::DeployRefused)
            .await;
        assert!(superseded(replayed), "live first: {live_first}");
        assert_eq!(
            log.newest_rule_mark(refresh.rule, Error::ApprovalRecord)
                .await
                .unwrap(),
            Some(ployz_decide::rule_mark::Mark {
                generation: 3,
                ended: true
            })
        );
    }
}

pub(in super::super) struct Held {
    release: std_mpsc::Sender<()>,
    answer: oneshot::Receiver<Result<(), Error>>,
}

pub(in super::super) fn hold(log: &ConsumptionLog) -> Held {
    let (entered, inside) = std_mpsc::channel();
    let (release, released) = std_mpsc::channel::<()>();
    let answer = log
        .submit_detached(move |log| {
            log.transact(Error::ApprovalRecord, |tx| {
                keep_floor(tx, Timestamp::from_millis(1).unwrap())?;
                entered.send(()).unwrap();
                let _ = released.recv();
                Ok(Commit(()))
            })
        })
        .unwrap();
    inside.recv().unwrap();
    Held { release, answer }
}

fn taken_copies(dir: &Path) -> Vec<String> {
    let connection = open(&dir.join(FILE_NAME)).unwrap();
    connection
        .prepare("SELECT place FROM copies ORDER BY place")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[tokio::test]
async fn a_full_log_refuses_an_operation_and_spends_nothing_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    let held = hold(&log);
    let steps: Vec<_> = (0..MAX_WAITING_OPERATIONS)
        .map(|index| copy_step(u32::try_from(index).unwrap(), CopyWindow::Open, "a"))
        .collect();
    let waiting: Vec<_> = steps
        .iter()
        .map(|step| {
            let mut taking = Box::pin(log.take_copy(step));
            assert!((&mut taking).now_or_never().is_none());
            taking
        })
        .collect();

    let refused = log
        .take_copy(&copy_step(9_999, CopyWindow::Open, "a"))
        .await;
    assert!(
        matches!(
            refused,
            Err(Error::ApprovalRecordUnavailable(LogUnavailable::Busy))
        ),
        "{refused:?}"
    );
    held.release.send(()).unwrap();
    held.answer.await.unwrap().unwrap();
    for taking in waiting {
        taking.await.unwrap();
    }
    log.close();
    let taken = taken_copies(dir.path());
    assert_eq!(taken.len(), MAX_WAITING_OPERATIONS);
    assert!(!taken.iter().any(|place| place.ends_with("/9999")));
}

#[tokio::test]
async fn an_operation_taken_runs_once_its_caller_stops_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    let held = hold(&log);
    let step = copy_step(0, CopyWindow::Open, "a");
    let mut taken = Box::pin(log.take_copy(&step));
    assert!((&mut taken).now_or_never().is_none());
    drop(taken);
    drop(log.take_copy(&copy_step(1, CopyWindow::Open, "a")));

    held.release.send(()).unwrap();
    log.close();

    let places = taken_copies(dir.path());
    assert!(
        matches!(places.as_slice(), [only] if only.ends_with("/0")),
        "{places:?}"
    );
}

#[tokio::test]
async fn a_closed_log_runs_what_it_took_and_never_opens_again() {
    let dir = tempfile::tempdir().unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    let held = hold(&log);
    let step = copy_step(0, CopyWindow::Open, "a");
    let mut taken = Box::pin(log.take_copy(&step));
    assert!((&mut taken).now_or_never().is_none());
    let closing = {
        let log = Arc::clone(&log);
        std::thread::spawn(move || log.close())
    };
    held.release.send(()).unwrap();
    closing.join().unwrap();
    taken.await.unwrap();
    assert_eq!(taken_copies(dir.path()).len(), 1);

    for entry in std::fs::read_dir(dir.path()).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    assert!(matches!(
        log.take_copy(&copy_step(1, CopyWindow::Open, "a")).await,
        Err(Error::ApprovalRecordUnavailable(LogUnavailable::Closed))
    ));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn a_panicked_operation_refuses_every_later_one() {
    let dir = tempfile::tempdir().unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    let panicked = log
        .run(|_| -> () { panic!("operation invariant violated") })
        .await;
    assert_eq!(panicked, Err(LogUnavailable::Closed));
    assert!(matches!(
        log.take_copy(&copy_step(0, CopyWindow::Open, "a")).await,
        Err(Error::ApprovalRecordUnavailable(LogUnavailable::Closed))
    ));
    log.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_stuck_on_the_disk_leaves_the_workers_free() {
    let dir = tempfile::tempdir().unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    let mut held = hold(&log);
    let release = held.release.clone();
    let (ran, watchdog) = std_mpsc::channel::<()>();
    std::thread::spawn(move || {
        if watchdog
            .recv_timeout(std::time::Duration::from_secs(10))
            .is_err()
        {
            let _ = release.send(());
        }
    });
    let cluster = SealingPublicKey::from_bytes([5; 32]);
    let service = QualifiedService::parse("app/web").unwrap();
    let waiters: Vec<_> = (0..4)
        .map(|_| {
            let (log, service) = (Arc::clone(&log), service.clone());
            tokio::spawn(async move {
                log.floor(cluster, &service, Timestamp::now(), Error::ApprovalRecord)
                    .await
            })
        })
        .collect();

    let ping = Arc::new(tokio::sync::Notify::new());
    let woke = tokio::spawn({
        let (log, ping) = (Arc::clone(&log), Arc::clone(&ping));
        async move {
            tokio::select! {
                biased;
                _ = log.observed_now(Timestamp::now) => false,
                () = ping.notified() => true,
            }
        }
    });
    ping.notify_one();
    assert!(
        woke.await.unwrap(),
        "a waiting caller woke for its own work"
    );
    for _ in 0..8 {
        tokio::spawn(async {}).await.unwrap();
    }
    assert!(
        held.answer.try_recv().is_err(),
        "every task ran while the commit was still stuck"
    );
    ran.send(()).unwrap();

    held.release.send(()).unwrap();
    held.answer.await.unwrap().unwrap();
    for waiter in waiters {
        waiter.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn each_service_that_runs_one_build_takes_its_own_hook_place() {
    use ployz_core::authority::{
        AttestKey, BuildClaim, BuildStage, BuiltImageDigest, CommitAuthority, CommitSha,
        PolicyDigest,
    };
    let dir = tempfile::tempdir().unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    let rule = RuleId::from_bytes([7; 16]);
    let claim = BuildClaim {
        cluster: SealingPublicKey::from_bytes([5; 32]),
        rule,
        generation: 1,
        service: ServiceName::parse("web").unwrap(),
        policy: PolicyDigest::from_bytes([1; 32]),
        commit: CommitSha::parse(&"a".repeat(40)).unwrap(),
        authority: CommitAuthority::Head,
        stage: BuildStage::Built {
            image: BuiltImageDigest::from_bytes([2; 32]),
            attest: AttestKey::from_bytes([3; 32]),
        },
    };
    let container = ployz_core::ContainerId::parse("c".repeat(64)).unwrap();
    for (service, nonce) in [("web", 1), ("worker", 2)] {
        log.consume_rule_hook(
            (rule, None),
            (&ServiceName::parse(service).unwrap(), &claim),
            &ployz_core::CreationKey::for_move(&container, uuid::Uuid::from_u128(nonce)),
            Error::CopyRefused,
        )
        .await
        .unwrap();
    }
}

mod receipts {
    use super::super::super::session_end::Issuer;
    use super::*;
    use ployz_core::{
        MachineSubnet, WaypostPublicKey, WireGuardPublicKey,
        authority::{
            Installation, Member, ReceiptTrust, SignedBodyDigest, Signer, VersionBodyDigest,
            receipt,
        },
    };

    const ISSUED: u64 = 1_000_000;
    const MINUTE: u64 = 60_000;

    fn at(millis: u64) -> Timestamp {
        Timestamp::from_millis(millis).unwrap()
    }

    fn cluster() -> SealingPublicKey {
        SealingPublicKey::from_bytes([5; 32])
    }

    fn member() -> (Member, Signer) {
        let signer = Signer::from_seed(&[1; 32]);
        let member = Member {
            id: MachineId::parse("1".repeat(32)).unwrap(),
            public_key: WireGuardPublicKey([1; 32]),
            waypost_key: WaypostPublicKey(*signer.public().as_bytes()),
            subnet: MachineSubnet::parse("10.210.1.0/24").unwrap(),
        };
        (member, signer)
    }

    fn installation() -> Installation {
        Installation {
            root: MachineId::parse("1".repeat(32)).unwrap(),
            network: "10.210.0.0/16".parse().unwrap(),
            cluster: cluster(),
        }
    }

    fn issuer() -> Issuer {
        let (member, signer) = member();
        Issuer::new(installation(), member, signer).unwrap()
    }

    fn trust() -> ReceiptTrust {
        ReceiptTrust {
            installation: installation(),
            issuers: vec![member().0],
        }
    }

    fn witness() -> SessionWitness {
        SessionWitness {
            grant: GrantDigest::from_bytes([2; 32]),
            signed: SignedBodyDigest::of("a bundle"),
        }
    }

    fn held(receipted: bool) -> SessionAdmit {
        SessionAdmit {
            index: 0,
            issued_at: at(ISSUED),
            expires_at: at(ISSUED + 15 * MINUTE),
            witness: witness(),
            version: VersionBodyDigest::of_body("a version"),
            receipted,
        }
    }

    fn api() -> QualifiedService {
        QualifiedService {
            namespace: Namespace::parse("app").unwrap(),
            name: ServiceName::parse("api").unwrap(),
        }
    }

    async fn admit(
        log: &ConsumptionLog,
        now: u64,
        receipted: bool,
        admit: Admit,
    ) -> Result<Vec<(u8, Timestamp)>, AuthorityRefusal> {
        let signature = Signature {
            key: 1_u8,
            at: at(ISSUED + MINUTE),
            signed: at(ISSUED + MINUTE),
            forget: false,
        };
        log.admit_versions(
            cluster(),
            &api(),
            (vec![signature], vec![held(receipted)]),
            move || Ok(at(now)),
            (admit, Some(issuer())),
        )
        .await
        .unwrap()
    }

    async fn kept(log: &ConsumptionLog) -> Option<(Timestamp, ReceiptProof)> {
        let asked = SessionAdmission {
            witness: witness(),
            version: VersionBodyDigest::of_body("a version"),
        };
        log.session_admissions(vec![asked]).await.unwrap().remove(0)
    }

    #[tokio::test]
    async fn another_signature_cannot_earn_a_receipt_for_a_forgotten_version() {
        let dir = tempfile::tempdir().unwrap();
        let log = ConsumptionLog::spawn(dir.path()).unwrap();
        let sig = |t, forget| Signature {
            key: 1_u8,
            at: at(t),
            signed: at(t),
            forget,
        };
        let latest = ISSUED + 2 * MINUTE;
        let signatures = vec![sig(ISSUED + MINUTE, false), sig(latest, true)];
        let admitted = log
            .admit_versions(
                cluster(),
                &api(),
                (signatures, vec![held(false)]),
                move || Ok(at(latest)),
                (Admit::Record, Some(issuer())),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(admitted, [(1, at(latest))]);
        assert!(
            kept(&log).await.is_none(),
            "the earlier version was refused at this commit"
        );
    }

    #[tokio::test]
    async fn only_a_recorded_live_admission_keeps_a_receipt_and_a_resend_keeps_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let log = ConsumptionLog::spawn(dir.path()).unwrap();
        let live = ISSUED + 2 * MINUTE;
        assert!(admit(&log, live, false, Admit::Check).await.is_ok());
        assert_eq!(
            kept(&log).await,
            None,
            "a check or preview earns no receipt"
        );

        assert!(admit(&log, live, false, Admit::Record).await.is_ok());
        let another = SessionAdmission {
            witness: SessionWitness {
                signed: SignedBodyDigest::of("a different bundle"),
                ..witness()
            },
            version: VersionBodyDigest::of_body("a version"),
        };
        assert_eq!(log.session_admissions(vec![another]).await.unwrap(), [None]);
        let (stamped, proof) = kept(&log).await.expect("a recorded admission");
        assert_eq!(stamped, at(live));
        let admitted = receipt::Receipted::Admission {
            witness: witness(),
            version: VersionBodyDigest::of_body("a version"),
        };
        assert_eq!(receipt::verify(&proof, admitted, &trust()), Some(at(live)));

        assert!(
            admit(&log, live + MINUTE, false, Admit::Record)
                .await
                .is_ok()
        );
        assert_eq!(
            kept(&log).await,
            Some((at(live), proof)),
            "the first receipt stands, with its own time"
        );
        drop(log);
        let reopened = ConsumptionLog::spawn(dir.path()).unwrap();
        assert_eq!(
            kept(&reopened).await,
            Some((at(live), proof)),
            "a lost reply finds the same receipt after a restart"
        );
    }

    #[tokio::test]
    async fn an_admission_whose_session_ended_or_lapsed_before_its_commit_stands_only_by_a_receipt()
    {
        let dir = tempfile::tempdir().unwrap();
        let log = ConsumptionLog::spawn(dir.path()).unwrap();
        let late = ISSUED + 20 * MINUTE;
        assert_eq!(
            admit(&log, late, false, Admit::Record).await,
            Err(AuthorityRefusal::Expired),
            "a session that lapsed after it was verified admits nothing at commit"
        );
        drop(log);
        let log = ConsumptionLog::spawn(dir.path()).unwrap();
        let earlier = ISSUED + 2 * MINUTE;
        assert_eq!(
            admit(&log, earlier, false, Admit::Record).await,
            Err(AuthorityRefusal::Expired),
            "the refused attempt kept its clock floor across restart and rollback"
        );
        assert!(
            admit(&log, earlier, true, Admit::Record).await.is_ok(),
            "a receipt from inside the window still stands"
        );
        assert_eq!(
            kept(&log).await,
            None,
            "a replay by receipt earns no new receipt"
        );

        let fresh = tempfile::tempdir().unwrap();
        let log = ConsumptionLog::spawn(fresh.path()).unwrap();
        log.end_session(witness().grant, at(ISSUED + 15 * MINUTE))
            .await
            .unwrap();
        assert_eq!(
            admit(&log, ISSUED + 2 * MINUTE, false, Admit::Record).await,
            Err(AuthorityRefusal::SessionEnded),
            "an End that lands before the commit refuses it"
        );
        assert_eq!(kept(&log).await, None);
    }

    #[tokio::test]
    async fn a_witness_is_kept_once_and_a_resend_answers_it_without_checking_again() {
        let dir = tempfile::tempdir().unwrap();
        let log = ConsumptionLog::spawn(dir.path()).unwrap();
        let live = at(ISSUED + MINUTE);
        let issue = |clock: &SessionClock| {
            issuer()
                .issue(receipt::Receipted::Witness(witness()), clock.now)
                .ok_or(AuthorityRefusal::Expired)
        };
        let first = log
            .witness_once(cluster(), witness(), move || live, issue)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.0, live);
        let resent = log
            .witness_once(
                cluster(),
                witness(),
                || at(ISSUED + 30 * MINUTE),
                |_: &SessionClock| Err(AuthorityRefusal::Expired),
            )
            .await
            .unwrap();
        assert_eq!(resent, Ok(first), "no new timestamp for a lost reply");
        let other = SessionWitness {
            signed: SignedBodyDigest::of("another bundle"),
            ..witness()
        };
        assert_eq!(
            log.witness_once(
                cluster(),
                other,
                || at(ISSUED + 30 * MINUTE),
                |_: &SessionClock| Err(AuthorityRefusal::Expired),
            )
            .await
            .unwrap(),
            Err(AuthorityRefusal::Expired),
            "a refused witness keeps nothing"
        );
    }
}
