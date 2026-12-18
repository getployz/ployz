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

#[tokio::test]
async fn the_approval_clock_never_runs_back_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let later = Timestamp::from_millis(2_000_000).unwrap();
    let earlier = Timestamp::from_millis(1_000_000).unwrap();
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    assert_eq!(log.observed_now(move || later).await.unwrap(), later);
    drop(log);
    let log = ConsumptionLog::spawn(dir.path()).unwrap();
    assert_eq!(
        log.observed_now(move || earlier).await.unwrap(),
        later,
        "a wall clock set back after a restart still reads the kept floor"
    );
}
