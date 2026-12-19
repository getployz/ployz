use super::*;
use futures_util::future::LocalBoxFuture;
use ployz_core::{
    Drain, HandoffOutcome, HandoffRestored, RestoreHandoffRequest, SlotKey, StopOptions,
};

const RUN: &str = "deploy-r";

fn made_by(key: &str, name: &str, run: &str) -> ContainerWant {
    let mut new = new_copy(key, spec(name), 2);
    new.deployment_id = Some(self::run(run));
    ContainerWant::Running {
        container: RunTarget::New(new),
        rotation: RunRotation::Pending,
        run: None,
    }
}

fn sent_by(mut want: ContainerWant, by: &str) -> ContainerWant {
    if let ContainerWant::Running { run, .. } = &mut want {
        *run = Some(self::run(by));
    }
    want
}

fn slot(key: &str, name: &str) -> SlotKey {
    new_copy(key, spec(name), 2).slot
}

fn handed_off(container: ContainerId, run: &str, to: SlotKey) -> ContainerWant {
    ContainerWant::Held {
        container: id(container),
        run: self::run(run),
        expect: Some(CopyRotation::In),
        handoff: Some(to),
    }
}

fn stopped_for(container: ContainerId, run: &str) -> ContainerWant {
    ContainerWant::Stopped {
        container: id(container),
        drain: Drain::NONE,
        stop: StopOptions::default(),
        run: Some(self::run(run)),
    }
}

fn ask(node: &Node, want: ContainerWant) -> LocalBoxFuture<'_, EnsuredContainer> {
    Box::pin(ensure(node, want))
}

fn routed<'a>(fleet: &'a Fleet, key: &'a str, name: &'a str) -> LocalBoxFuture<'a, ContainerId> {
    Box::pin(fleet.routed(0, key, name, 1))
}

fn resume(node: &Node) -> LocalBoxFuture<'_, ()> {
    Box::pin(node.service.local.resume_restores())
}

/// The Service `name`'s copies belong to, as the daemon's claims and records key it.
fn key(name: &str) -> ployz_core::ServiceKey {
    ployz_core::ServiceKey::new(service(name).namespace, spec(name).service_id)
}

fn restore<'a>(node: &'a Node, run: &str, name: &str) -> LocalBoxFuture<'a, Vec<HandoffRestored>> {
    restore_over(node, run, name, false)
}

fn restore_over<'a>(
    node: &'a Node,
    run: &str,
    name: &str,
    own_socket: bool,
) -> LocalBoxFuture<'a, Vec<HandoffRestored>> {
    let mut request = Request::new(
        op::RestoreHandoff::into_request(RestoreHandoffRequest {
            deploy_lease: None,
            run: self::run(run),
            service: service(name),
            service_id: Some(spec(name).service_id),
        })
        .encode()
        .unwrap(),
    );
    if own_socket {
        request
            .extensions_mut()
            .insert(tonic::transport::server::UdsConnectInfo {
                peer_addr: None,
                peer_cred: None,
            });
    }
    Box::pin(async move {
        node.service
            .restore_handoff(request)
            .answered()
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap()
            .decode::<op::RestoreHandoff>()
            .unwrap()
            .copies
    })
}

fn restored(old: ContainerId, outcome: HandoffOutcome) -> Vec<HandoffRestored> {
    vec![HandoffRestored { old, outcome }]
}

fn handed_off_and_stopped<'a>(fleet: &'a Fleet, name: &'a str) -> LocalBoxFuture<'a, ContainerId> {
    Box::pin(async move {
        let node = fleet.node(0);
        let (old_key, new_key) = (format!("{name}-old"), format!("{name}-new"));
        let old = routed(fleet, &old_key, name).await;
        ensured(&ask(node, handed_off(old, RUN, slot(&new_key, name))).await);
        ensured(&ask(node, stopped_for(old, RUN)).await);
        assert!(!node.running(old));
        old
    })
}

fn handed_off_by(node: &Node, copy: ContainerId) -> LocalBoxFuture<'_, Option<DeploymentLogId>> {
    Box::pin(async move {
        node.runtime
            .observation()
            .inspect_managed(&copy, &node.row.id)
            .await
            .unwrap()
            .handed_off
            .clone()
    })
}

#[tokio::test]
async fn a_restore_routes_the_copy_a_dead_run_stopped() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    assert_eq!(handed_off_by(node, old).await, Some(run(RUN)));

    assert_eq!(
        restore(node, RUN, "api").await,
        restored(old, HandoffOutcome::Restored)
    );
    assert!(node.running(old));
    assert_eq!(node.rotation(old).await, CopyRotation::In);
    assert_eq!(handed_off_by(node, old).await, None);
    assert_eq!(restore(node, RUN, "api").await, Vec::new());
}

#[tokio::test]
async fn a_restore_over_the_servers_own_socket_starts_a_copy_it_kept_no_admission_for() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    rusqlite::Connection::open(node.runtime.spec_store_path_for_test())
        .unwrap()
        .execute("DELETE FROM admitted WHERE id = ?1", [old.to_string()])
        .unwrap();

    assert_eq!(
        restore_over(node, RUN, "api", true).await,
        restored(old, HandoffOutcome::Restored)
    );
    assert!(node.running(old));
}

fn forget_admission(node: &Node, copy: ContainerId) {
    rusqlite::Connection::open(node.runtime.spec_store_path_for_test())
        .unwrap()
        .execute("DELETE FROM admitted WHERE id = ?1", [copy.to_string()])
        .unwrap();
}

#[tokio::test]
async fn a_restore_starts_a_copy_with_no_kept_admission_its_run_stopped() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    forget_admission(node, old);

    assert_eq!(
        restore(node, RUN, "api").await,
        restored(old, HandoffOutcome::Restored)
    );
    assert!(node.running(old));
}

fn operator(
    node: &Node,
    want: ContainerWant,
) -> LocalBoxFuture<'_, Result<EnsuredContainer, tonic::Status>> {
    let mut request = Request::new(
        op::EnsureContainer::into_request(EnsureContainerRequest {
            deploy_lease: None,
            want,
            rule: None,
            versions: Vec::new(),
        })
        .encode()
        .unwrap(),
    );
    request
        .metadata_mut()
        .insert(ployz_core::OPERATOR_SCOPE_HEADER, "1".parse().unwrap());
    Box::pin(async move {
        node.service
            .ensure_container(request)
            .answered()
            .await
            .map(|answer| {
                answer
                    .into_inner()
                    .decode_response()
                    .unwrap()
                    .decode::<op::EnsureContainer>()
                    .unwrap()
            })
    })
}

#[tokio::test]
async fn an_operator_starts_no_copy_with_no_kept_admission_its_run_did_not_stop() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = routed(&fleet, "api-old", "api").await;
    node.set_state(old, json!({"Status": "exited", "ExitCode": 0}));
    forget_admission(node, old);

    let marked = operator(node, handed_off(old, RUN, slot("api-new", "api")))
        .await
        .unwrap();
    assert!(
        matches!(
            marked,
            EnsuredContainer::Ensured {
                rotation_written: true,
                ..
            }
        ),
        "{marked:?}"
    );
    let started = operator(
        node,
        ContainerWant::Running {
            container: RunTarget::Existing(id(old)),
            rotation: RunRotation::Pending,
            run: Some(run(RUN)),
        },
    )
    .await
    .unwrap_err();

    assert!(
        started
            .message()
            .contains("made before this server's upgrade"),
        "{started:?}"
    );
    assert!(!node.running(old));
}

#[tokio::test]
async fn a_restore_removes_the_runs_copy_before_it_starts_the_old_one() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    let new = present(&ask(node, made_by("api-new", "api", RUN)).await);
    assert!(node.running(new));
    let before = node.requests().len();

    assert_eq!(
        restore(node, RUN, "api").await,
        restored(old, HandoffOutcome::Restored)
    );
    assert!(node.container(new).is_none());
    assert!(node.running(old));
    let requests = node.requests().split_off(before);
    let at = |method: axum::http::Method, copy: ContainerId, tail: &str| {
        requests
            .iter()
            .position(|(sent, path)| {
                *sent == method && path.contains(&copy.to_string()) && path.ends_with(tail)
            })
            .unwrap_or_else(|| panic!("no {method} {tail} of {copy} in {requests:?}"))
    };
    let removed = at(axum::http::Method::DELETE, new, "");
    let started = at(axum::http::Method::POST, old, "/start");
    assert!(
        removed < started,
        "the old copy started before the run's copy was removed: {requests:?}"
    );
}

#[tokio::test]
async fn a_restore_keeps_a_replacement_that_is_in() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    let new = present(&ask(node, made_by("api-new", "api", RUN)).await);
    let routed = ask(node, into(new, None, Some(CopyRotation::Pending))).await;
    assert_eq!(rotation_of(&routed), CopyRotation::In);

    assert_eq!(
        restore(node, RUN, "api").await,
        restored(old, HandoffOutcome::KeptReplacement { replacement: new })
    );
    assert!(node.running(new));
    assert!(!node.running(old));
    assert_eq!(node.rotation(old).await, CopyRotation::Held(run(RUN)));
}

#[tokio::test]
async fn a_restore_takes_out_a_replacement_the_rollback_held() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    let new = present(&ask(node, made_by("api-new", "api", RUN)).await);
    ask(node, into(new, None, Some(CopyRotation::Pending))).await;
    ensured(&ask(node, held(new, RUN, Some(CopyRotation::In))).await);
    ensured(&ask(node, stopped_for(new, RUN)).await);

    assert_eq!(
        restore(node, RUN, "api").await,
        restored(old, HandoffOutcome::Restored)
    );
    assert!(node.container(new).is_none());
    assert!(node.running(old));
    assert_eq!(node.rotation(old).await, CopyRotation::In);
}

#[tokio::test]
async fn a_restored_run_is_refused_its_late_steps_on_the_service() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let unstarted = present(&ask(node, made_by("api-unstarted", "api", RUN)).await);
    ensured(&ask(node, stopped(unstarted)).await);
    let routed = routed(&fleet, "api-old", "api").await;
    let other = present(&ask(node, made_by("api-other", "api", "deploy-other")).await);
    assert_eq!(restore(node, RUN, "api").await, Vec::new());
    let copies = || {
        node.fake
            .named_containers
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .len()
    };
    let made = copies();

    for (step, want) in [
        ("create", made_by("api-late", "api", RUN)),
        (
            "start",
            ContainerWant::Running {
                container: RunTarget::Existing(id(unstarted)),
                rotation: RunRotation::Pending,
                run: None,
            },
        ),
        ("In", into(unstarted, None, Some(CopyRotation::Pending))),
        ("Held", handed_off(routed, RUN, slot("api-late", "api"))),
        ("stop", stopped_for(other, RUN)),
    ] {
        let reply = ask(node, want).await;
        assert!(
            matches!(
                &reply,
                EnsuredContainer::Refused { refusal, .. }
                    if refusal.reason == ContainerRefusalReason::RunRestored
            ),
            "the restored run's {step} landed: {reply:?}"
        );
    }
    assert!(!node.running(unstarted));
    assert_eq!(node.rotation(routed).await, CopyRotation::In);
    assert!(node.running(other));
    assert_eq!(copies(), made, "the restored run made a copy");

    ensured(&ask(node, stopped(other)).await);
    assert!(!node.running(other));
    present(&ask(node, made_by("web-new", "web", RUN)).await);
}

#[tokio::test]
async fn a_persons_stop_ends_the_hand_off_whether_or_not_the_copy_still_ran() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let running = routed(&fleet, "api-old", "api").await;
    ensured(&ask(node, handed_off(running, RUN, slot("api-new", "api"))).await);
    let already = handed_off_and_stopped(&fleet, "web").await;

    for copy in [running, already] {
        ensured(&ask(node, stopped(copy)).await);
    }

    for (copy, name) in [(running, "api"), (already, "web")] {
        assert_eq!(restore(node, RUN, name).await, Vec::new());
        assert!(
            !node.running(copy),
            "a Restore started {name} after a person stopped it"
        );
        assert_eq!(node.rotation(copy).await, CopyRotation::Held(run(RUN)));
    }
}

#[tokio::test]
async fn a_hold_that_names_no_slot_or_is_already_met_marks_nothing() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = routed(&fleet, "api-old", "api").await;
    ensured(&ask(node, held(old, RUN, Some(CopyRotation::In))).await);
    ensured(
        &ask(
            node,
            ContainerWant::Held {
                container: id(old),
                run: run(RUN),
                expect: Some(CopyRotation::Held(run(RUN))),
                handoff: Some(slot("api-new", "api")),
            },
        )
        .await,
    );
    ensured(&ask(node, stopped_for(old, RUN)).await);

    assert_eq!(restore(node, RUN, "api").await, Vec::new());
    assert!(!node.running(old));
}

#[tokio::test]
async fn the_boot_pass_finishes_a_restore_a_restart_cut_off_and_no_other_hand_off() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    let live = routed(&fleet, "web-old", "web").await;
    ensured(
        &ask(
            node,
            handed_off(live, "deploy-live", slot("web-new", "web")),
        )
        .await,
    );
    ensured(&ask(node, stopped_for(live, "deploy-live")).await);
    node.runtime
        .lifecycle()
        .refuse_run(&run(RUN), &key("api"))
        .await
        .unwrap();

    resume(node).await;

    assert!(node.running(old));
    assert_eq!(node.rotation(old).await, CopyRotation::In);
    assert!(
        !node.running(live),
        "the boot pass restored a live run's hand-off"
    );
    assert_eq!(
        node.rotation(live).await,
        CopyRotation::Held(run("deploy-live"))
    );
    assert_eq!(restore(node, RUN, "api").await, Vec::new());
}

#[tokio::test]
async fn a_restored_run_cannot_bring_back_a_copy_a_person_stopped_but_the_person_can() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    ensured(&ask(node, stopped(old)).await);
    assert_eq!(restore(node, RUN, "api").await, Vec::new());
    let back_in = || into(old, Some(run(RUN)), Some(CopyRotation::Held(run(RUN))));

    refused(
        &ask(node, sent_by(back_in(), RUN)).await,
        ContainerRefusalReason::RunRestored,
    );
    assert!(!node.running(old));
    assert_eq!(node.rotation(old).await, CopyRotation::Held(run(RUN)));

    let started = ask(node, back_in()).await;
    assert_eq!(rotation_of(&started), CopyRotation::In, "{started:?}");
    assert!(node.running(old));
}

#[tokio::test]
async fn a_restored_runs_in_of_a_copy_the_restore_routed_is_refused() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    assert_eq!(
        restore(node, RUN, "api").await,
        restored(old, HandoffOutcome::Restored)
    );
    let before = node.requests().len();

    let late = sent_by(
        into(old, Some(run(RUN)), Some(CopyRotation::Held(run(RUN)))),
        RUN,
    );
    refused(&ask(node, late).await, ContainerRefusalReason::RunRestored);
    assert!(node.running(old));
    assert_eq!(node.rotation(old).await, CopyRotation::In);
    let sent = node.requests().split_off(before);
    assert!(
        sent.iter()
            .all(|(method, _)| *method == axum::http::Method::GET),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_later_run_brings_in_a_replacement_a_restore_kept() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    let new = present(&ask(node, made_by("api-new", "api", RUN)).await);
    ask(node, into(new, None, Some(CopyRotation::Pending))).await;
    assert_eq!(
        restore(node, RUN, "api").await,
        restored(old, HandoffOutcome::KeptReplacement { replacement: new })
    );

    let later = "deploy-later";
    ensured(&ask(node, held(new, later, Some(CopyRotation::In))).await);
    ensured(&ask(node, stopped_for(new, later)).await);
    let back = ask(
        node,
        sent_by(
            into(new, Some(run(later)), Some(CopyRotation::Held(run(later)))),
            later,
        ),
    )
    .await;
    assert_eq!(rotation_of(&back), CopyRotation::In, "{back:?}");
    assert!(node.running(new));
}

#[tokio::test]
async fn a_resent_create_of_a_restored_run_does_not_start_the_copy_it_held() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = routed(&fleet, "api-old", "api").await;
    let create = made_by("api-new", "api", RUN);
    let new = present(&ask(node, create.clone()).await);
    ask(node, into(new, None, Some(CopyRotation::Pending))).await;
    ensured(&ask(node, held(new, RUN, Some(CopyRotation::In))).await);
    ensured(&ask(node, stopped_for(new, RUN)).await);
    assert_eq!(restore(node, RUN, "api").await, Vec::new());

    refused(
        &ask(node, create).await,
        ContainerRefusalReason::RunRestored,
    );
    assert!(!node.running(new));
    assert!(node.running(old));
}

#[tokio::test]
async fn a_restore_keeps_a_replacement_another_run_holds() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    let new = present(&ask(node, made_by("api-new", "api", RUN)).await);
    ask(node, into(new, None, Some(CopyRotation::Pending))).await;
    let other = "deploy-other";
    ensured(&ask(node, held(new, other, Some(CopyRotation::In))).await);
    ensured(&ask(node, stopped_for(new, other)).await);

    assert_eq!(
        restore(node, RUN, "api").await,
        restored(old, HandoffOutcome::KeptReplacement { replacement: new })
    );
    assert!(node.container(new).is_some());
    assert_eq!(node.rotation(new).await, CopyRotation::Held(run(other)));
    assert!(!node.running(old));
    assert_eq!(node.rotation(old).await, CopyRotation::Held(run(RUN)));
}

#[tokio::test]
async fn a_restore_finishes_after_its_caller_stops_waiting() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    let creates = node.service.local.owner().claims().creates_for_test().await;
    let committed = Box::pin(async {
        while !node
            .runtime
            .observation()
            .run_refused(&run(RUN), &key("api"))
            .await
            .unwrap()
        {
            tokio::task::yield_now().await;
        }
    });
    tokio::select! {
        copies = restore(node, RUN, "api") => panic!("the Restore ended under the create lock: {copies:?}"),
        () = committed => {}
    }
    drop(creates);

    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !(node.running(old) && node.rotation(old).await == CopyRotation::In) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Restore ended with its caller");
}

#[tokio::test]
async fn a_restore_finishes_when_its_caller_leaves_before_the_refusal() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    let (claims, api) = (node.service.local.owner().claims(), key("api"));
    let claim = claims.service_for_test(&api).await;
    let alone = claims.service_holders_for_test(&api);
    let queued = Box::pin(async {
        while claims.service_holders_for_test(&api) == alone {
            tokio::task::yield_now().await;
        }
    });
    tokio::select! {
        biased;
        copies = restore(node, RUN, "api") => panic!("the Restore ended under the Service's claim: {copies:?}"),
        () = queued => {}
    }
    drop(claim);

    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while !(node.running(old) && node.rotation(old).await == CopyRotation::In) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Restore ended with its caller");
    assert!(
        node.runtime
            .observation()
            .run_refused(&run(RUN), &api)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_restored_runs_in_of_a_copy_it_adopted_running_is_refused() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let theirs = made_by("api-new", "api", "deploy-s");
    let copy = present(&ask(node, theirs.clone()).await);
    assert!(node.running(copy));
    assert_eq!(restore(node, RUN, "api").await, Vec::new());

    let ContainerWant::Running {
        container: RunTarget::New(mut new),
        ..
    } = theirs
    else {
        unreachable!("made_by makes a new copy");
    };
    new.deployment_id = Some(run(RUN));
    let ours = ContainerWant::Running {
        container: RunTarget::New(new),
        rotation: RunRotation::In {
            run: None,
            expect: Some(CopyRotation::Pending),
        },
        run: None,
    };
    refused(&ask(node, ours).await, ContainerRefusalReason::RunRestored);
    assert_eq!(node.rotation(copy).await, CopyRotation::Pending);
}

#[tokio::test]
async fn a_restored_runs_restart_of_a_pending_copy_it_stopped_is_refused() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = present(&ask(node, made_by("api-old", "api", "deploy-o")).await);
    ensured(&ask(node, stopped_for(old, RUN)).await);
    assert_eq!(restore(node, RUN, "api").await, Vec::new());

    let restart = ContainerWant::Running {
        container: RunTarget::Existing(id(old)),
        rotation: RunRotation::Pending,
        run: Some(run(RUN)),
    };
    refused(
        &ask(node, restart).await,
        ContainerRefusalReason::RunRestored,
    );
    assert!(!node.running(old));
}

#[tokio::test]
async fn a_persons_start_is_refused_while_a_restore_is_open() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    let new = present(&ask(node, made_by("api-new", "api", RUN)).await);
    let creates = node.service.local.owner().claims().creates_for_test().await;
    let mut restoring = restore(node, RUN, "api");
    let committed = Box::pin(async {
        while !node
            .runtime
            .observation()
            .run_refused(&run(RUN), &key("api"))
            .await
            .unwrap()
        {
            tokio::task::yield_now().await;
        }
    });
    tokio::select! {
        copies = &mut restoring => panic!("the Restore ended under the create lock: {copies:?}"),
        () = committed => {}
    }

    let start = ask(
        node,
        into(old, Some(run(RUN)), Some(CopyRotation::Held(run(RUN)))),
    );
    let started = tokio::select! {
        copies = &mut restoring => panic!("the Restore ended under the create lock: {copies:?}"),
        started = start => started,
    };
    refused(&started, ContainerRefusalReason::RunRestored);
    assert!(!node.running(old));
    drop(creates);

    assert_eq!(restoring.await, restored(old, HandoffOutcome::Restored));
    assert!(node.container(new).is_none());
    assert!(node.running(old));
}

#[tokio::test]
async fn a_restore_leaves_the_replacement_once_a_newer_run_took_the_old_copy_out() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let old = handed_off_and_stopped(&fleet, "api").await;
    let new = present(&ask(node, made_by("api-new", "api", RUN)).await);
    let (claims, api) = (node.service.local.owner().claims(), &key("api"));
    let creates = claims.creates_for_test().await;
    let mut restoring = restore(node, RUN, "api");
    let committed = Box::pin(async {
        while !node
            .runtime
            .observation()
            .run_refused(&run(RUN), api)
            .await
            .unwrap()
        {
            tokio::task::yield_now().await;
        }
    });
    tokio::select! {
        copies = &mut restoring => panic!("the Restore ended under the create lock: {copies:?}"),
        () = committed => {}
    }

    let claim = claims.service_for_test(api).await;
    let alone = claims.service_holders_for_test(api);
    let mut taking = ask(node, out(old, true, Some(CopyRotation::Held(run(RUN)))));
    let queued = |behind| {
        Box::pin(async move {
            while claims.service_holders_for_test(api) < alone + behind {
                tokio::task::yield_now().await;
            }
        })
    };
    tokio::select! {
        biased;
        copies = &mut restoring => panic!("the Restore ended under the Service's claim: {copies:?}"),
        taken = &mut taking => panic!("the Out ended under the Service's claim: {taken:?}"),
        () = queued(1) => {}
    }
    drop(creates);
    tokio::select! {
        biased;
        copies = &mut restoring => panic!("the Restore ended under the Service's claim: {copies:?}"),
        taken = &mut taking => panic!("the Out ended under the Service's claim: {taken:?}"),
        () = queued(2) => {}
    }
    drop(claim);

    let (copies, taken) = tokio::join!(restoring, taking);
    assert_eq!(rotation_of(&taken), CopyRotation::Out, "{taken:?}");
    assert_eq!(copies, restored(old, HandoffOutcome::Released));
    assert!(node.running(new));
    assert_eq!(node.rotation(new).await, CopyRotation::Pending);
}

#[tokio::test]
async fn a_restored_runs_create_is_refused_whichever_run_labels_the_copy() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    assert_eq!(restore(node, RUN, "api").await, Vec::new());

    for label in [Some(run("deploy-s")), None] {
        let mut new = new_copy("api-new", spec("api"), 2);
        new.deployment_id = label;
        let create = ContainerWant::Running {
            container: RunTarget::New(new),
            rotation: RunRotation::Pending,
            run: Some(run(RUN)),
        };
        let answer = ask(node, create).await;
        refused(&answer, ContainerRefusalReason::RunRestored);
        assert!(
            matches!(
                answer,
                EnsuredContainer::Refused {
                    now: ContainerNow::Absent { .. },
                    ..
                }
            ),
            "{answer:?}"
        );
    }
}
