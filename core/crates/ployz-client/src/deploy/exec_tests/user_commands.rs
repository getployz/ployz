use std::time::Duration;

use ployz_core::{
    AnonymousVolumes, ContainerDetails, ContainerLocator, ContainerNow, ContainerObservation,
    ContainerWant, CopyRotation, DeploymentLogId, Drain, EnsuredContainer, HealthVerdict,
    ImagePulled, MachineId, QualifiedService, ResolvedServiceSpec, RpcError, RpcErrorCode,
    RunRotation, RunTarget, SlotKey, StopOptions,
};

use super::*;
use crate::deploy::cleanup::{self, HandedBack, ServiceStarted, UserStarted};

struct Recording {
    fake: Scripted,
    wants: Mutex<Vec<ContainerWant>>,
    lease: Option<Lease>,
    /// Once a copy comes In, this proxy keeps routing none for this many reads.
    behind: Mutex<Option<(MachineId, usize)>>,
}

/// A Deploy's lease that lands as the want numbered `from` is sent and, once `refusals`
/// wants were refused, ends as `then` leaves the copies.
struct Lease {
    from: usize,
    refusals: Mutex<usize>,
    then: fn(&Scripted),
}

fn lease_held() -> RpcError {
    RpcError::conflict("A Deploy holds this Environment on this Server.")
        .with_details(serde_json::json!({ "reason": ployz_core::DEPLOY_LEASE_HELD }))
}

impl Recording {
    fn of(fake: Scripted) -> Self {
        Self {
            fake,
            wants: Mutex::new(Vec::new()),
            lease: None,
            behind: Mutex::new(None),
        }
    }

    fn wants(&self) -> Vec<ContainerWant> {
        self.wants.lock().unwrap().clone()
    }
}

impl Session for Recording {}

impl CopyLifecycle for Recording {
    async fn service_containers(
        &self,
        service: &QualifiedService,
    ) -> Result<Vec<ContainerObservation>, RpcError> {
        self.fake.service_containers(service).await
    }

    async fn servers_cut_off(&self) -> BTreeSet<MachineId> {
        self.fake.servers_cut_off().await
    }

    async fn replicated_containers(&self) -> Result<Vec<ContainerObservation>, RpcError> {
        self.fake.replicated_containers().await
    }

    async fn containers_in_own_store(
        &self,
        machine_id: &MachineId,
    ) -> Result<Vec<ContainerObservation>, RpcError> {
        self.fake.containers_in_own_store(machine_id).await
    }

    async fn ensure_container(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<(ContainerNow, Option<HealthVerdict>), RpcError> {
        self.wants.lock().unwrap().push(want.clone());
        self.fake.ensure_container(machine_id, want).await
    }

    async fn check_new(&self, machine_id: &MachineId, want: ContainerWant) -> Result<(), RpcError> {
        self.fake.check_new(machine_id, want).await
    }

    async fn ensure_new(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<EnsuredContainer, RpcError> {
        self.wants.lock().unwrap().push(want.clone());
        self.fake.ensure_new(machine_id, want).await
    }

    async fn ensure_unsettled(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
    ) -> Result<EnsuredContainer, RpcError> {
        let sent = {
            let mut wants = self.wants.lock().unwrap();
            wants.push(want.clone());
            wants.len()
        };
        if let Some(lease) = self.lease.as_ref().filter(|lease| sent > lease.from) {
            let mut refusals = lease.refusals.lock().unwrap();
            if *refusals > 0 {
                *refusals -= 1;
                if *refusals == 0 {
                    (lease.then)(&self.fake);
                }
                return Err(lease_held());
            }
        }
        self.fake.ensure_unsettled(machine_id, want).await
    }

    async fn inspect_container(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
    ) -> Result<ContainerDetails, RpcError> {
        self.fake.inspect_container(machine_id, container_id).await
    }

    async fn restore_and_fence_handoff(
        &self,
        machine_id: &MachineId,
        run: &DeploymentLogId,
        (service, service_id): (&QualifiedService, Option<ployz_core::ServiceId>),
    ) -> Result<ployz_core::HandoffsRestored, RpcError> {
        self.fake
            .restore_and_fence_handoff(machine_id, run, (service, service_id))
            .await
    }

    async fn read_live_routes(
        &self,
        observer: Observer,
        questions: &[ployz_core::RouteQuestion],
        within: std::time::Duration,
    ) -> Result<ployz_core::LiveRoutesRead, RpcError> {
        let mut read = self
            .fake
            .read_live_routes(observer, questions, within)
            .await?;
        let came_in = matches!(
            self.wants.lock().unwrap().last(),
            Some(ContainerWant::Running { .. })
        );
        if let Some((proxy, reads)) = self.behind.lock().unwrap().as_mut()
            && came_in
            && *reads > 0
        {
            *reads -= 1;
            for answer in &mut read.answers {
                answer.routes.insert(*proxy, Some(BTreeMap::new()));
            }
        }
        Ok(read)
    }
}

impl DeployOperations for Recording {
    async fn mirror_volume(
        &self,
        machine_id: &MachineId,
        request: ployz_core::MirrorVolumeRequest,
    ) -> Result<ployz_core::mirror::VolumeMirrors, RpcError> {
        self.fake.mirror_volume(machine_id, request).await
    }

    async fn snapshot_volume(
        &self,
        machine_id: &MachineId,
        request: ployz_core::mirror::SnapshotVolumeRequest,
    ) -> Result<ployz_core::mirror::VolumeSnapshotTaken, RpcError> {
        self.fake.snapshot_volume(machine_id, request).await
    }

    async fn prepare_volumes(
        &self,
        machine_id: &MachineId,
        specs: &[ployz_core::ServiceStorageSpec],
    ) -> Result<ployz_core::PreparedVolumes, RpcError> {
        self.fake.prepare_volumes(machine_id, specs).await
    }

    async fn remove_volume(&self, id: &ployz_core::ObservedVolume) -> Result<(), RpcError> {
        self.fake.remove_volume(id).await
    }

    async fn update_container_limits(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
        spec: &ResolvedServiceSpec,
    ) -> Result<ContainerLimitsUpdated, RpcError> {
        self.fake
            .update_container_limits(machine_id, container_id, spec)
            .await
    }

    async fn update_container_placement(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
        spec: &ResolvedServiceSpec,
    ) -> Result<ployz_core::ContainerPlacementUpdated, RpcError> {
        self.fake
            .update_container_placement(machine_id, container_id, spec)
            .await
    }

    async fn runs_global(
        &self,
        machine_id: &MachineId,
        slot: &SlotKey,
        spec: &ResolvedServiceSpec,
    ) -> Result<bool, RpcError> {
        self.fake.runs_global(machine_id, slot, spec).await
    }

    async fn ensure_image(
        &self,
        machine_id: &MachineId,
        spec: &ResolvedServiceSpec,
        auth: Option<ployz_core::SealedLogin>,
        holders: &crate::image::ImageHolders,
    ) -> Result<ImagePulled, RpcError> {
        self.fake
            .ensure_image(machine_id, spec, auth, holders)
            .await
    }
}

#[derive(Clone, Copy, Debug)]
enum Command {
    Stop,
    Start,
    Restart,
    Remove,
}

struct Ran {
    answer: Result<Option<UserStarted>, RpcError>,
    handed_back: Option<HandedBack>,
    wants: Vec<ContainerWant>,
    rotation: Option<CopyRotation>,
    fake: Scripted,
}

async fn run_command(command: Command, recording: Recording) -> Ran {
    let (machine, copy) = (machine('a'), container('1'));
    let none = || StopOptions {
        signal: None,
        grace_period_seconds: None,
    };
    let mut handed_back = None;
    let answer = match command {
        Command::Stop => cleanup::user_stop(
            &recording,
            &machine,
            &copy,
            none(),
            &CancellationToken::new(),
        )
        .await
        .map(|()| None),
        Command::Start => {
            match cleanup::start_or_take_back_handoff(&recording, &machine, &copy).await {
                Ok(ServiceStarted::Started(started)) => Ok(Some(started)),
                Ok(ServiceStarted::HandedBack(back)) => {
                    handed_back = Some(back);
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        }
        Command::Restart => cleanup::user_restart(
            &recording,
            &machine,
            &copy,
            none(),
            &CancellationToken::new(),
        )
        .await
        .map(Some),
        Command::Remove => {
            cleanup::user_remove(&recording, &machine, &copy, &CancellationToken::new())
                .await
                .map(|()| None)
        }
    };
    recording.fake.assert_done();
    Ran {
        answer,
        handed_back,
        wants: recording.wants(),
        rotation: recording.fake.rotation(&copy),
        fake: recording.fake,
    }
}

async fn row(command: Command, rotation: CopyRotation, stopped: bool, steps: Vec<Step>) -> Ran {
    let (machine, copy) = (machine('a'), container('1'));
    let fake = Scripted::new(steps).with_copy(&machine, &copy, rotation);
    fake.record(copy, |recorded| recorded.stopped = stopped);
    run_command(command, Recording::of(fake)).await
}

fn inspected() -> Step {
    observed(Call::Inspect(machine('a'), container('1')), running())
}

fn copy_call(call: fn(MachineId, ContainerId) -> Call) -> Step {
    ok(call(machine('a'), container('1')))
}

fn id() -> ContainerLocator {
    ContainerLocator::Id(container('1'))
}

fn held(run: &DeploymentLogId, expect: CopyRotation) -> ContainerWant {
    ContainerWant::Held {
        container: id(),
        run: run.clone(),
        expect: Some(expect),
        handoff: None,
    }
}

fn stopped() -> ContainerWant {
    ContainerWant::Stopped {
        container: id(),
        drain: Drain::DEFAULT,
        stop: StopOptions {
            signal: None,
            grace_period_seconds: None,
        },
        run: None,
    }
}

fn brought_in(run: Option<&DeploymentLogId>, expect: CopyRotation) -> ContainerWant {
    ContainerWant::Running {
        container: RunTarget::Existing(id()),
        rotation: RunRotation::In {
            run: run.cloned(),
            expect: Some(expect),
        },
        run: None,
    }
}

fn started_pending() -> ContainerWant {
    ContainerWant::Running {
        container: RunTarget::Existing(id()),
        rotation: RunRotation::Pending,
        run: None,
    }
}

fn out(expect: CopyRotation) -> ContainerWant {
    ContainerWant::Out {
        container: id(),
        allow_empty: true,
        expect: Some(expect),
    }
}

fn gone() -> ContainerWant {
    ContainerWant::Gone {
        container: id(),
        drain: Drain::DEFAULT,
        anonymous_volumes: AnonymousVolumes::keep(),
    }
}

fn held_run(rotation: &Option<CopyRotation>) -> DeploymentLogId {
    match rotation {
        Some(CopyRotation::Held(run)) => run.clone(),
        other => panic!("expected a Held copy, found {other:?}"),
    }
}

/// Named, with the rotation it keeps, and never routed by a user command.
fn not_admitted(ran: &Ran, rotation: &str) {
    let error = ran.answer.as_ref().unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
    assert!(
        error.message.contains(&container('1').to_string())
            && error.message.contains(&format!(
                "left {rotation} and not routed: no Deploy brought it In"
            )),
        "{error:?}"
    );
}

fn conflict(ran: &Ran) {
    let error = ran.answer.as_ref().unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
    assert!(
        error.message.contains("Deploy the Service again"),
        "{error:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn user_stop_start_restart_remove() {
    let theirs = DeploymentLogId::parse("stopped-before").unwrap();

    for rotation in [CopyRotation::In, CopyRotation::Pending] {
        let ran = row(
            Command::Stop,
            rotation.clone(),
            false,
            vec![inspected(), copy_call(Call::Stop)],
        )
        .await;
        ran.answer.unwrap();
        let run = held_run(&ran.rotation);
        assert_ne!(run, theirs);
        assert_eq!(ran.wants, [held(&run, rotation), stopped()]);
    }

    let ran = row(
        Command::Stop,
        CopyRotation::Held(theirs.clone()),
        false,
        vec![inspected(), copy_call(Call::Stop)],
    )
    .await;
    ran.answer.unwrap();
    assert_eq!(ran.rotation, Some(CopyRotation::Held(theirs.clone())));
    assert_eq!(
        ran.wants,
        [held(&theirs, CopyRotation::Held(theirs.clone())), stopped()]
    );

    let ran = row(
        Command::Stop,
        CopyRotation::Out,
        false,
        vec![inspected(), copy_call(Call::Stop)],
    )
    .await;
    ran.answer.unwrap();
    assert_eq!(ran.rotation, Some(CopyRotation::Out));
    assert_eq!(ran.wants, [stopped()]);

    let ran = row(
        Command::Start,
        CopyRotation::Held(theirs.clone()),
        true,
        vec![inspected(), copy_call(Call::Restart)],
    )
    .await;
    assert_eq!(ran.answer.unwrap(), Some(UserStarted::In));
    assert_eq!(ran.rotation, Some(CopyRotation::In));
    assert_eq!(
        ran.wants,
        [brought_in(
            Some(&theirs),
            CopyRotation::Held(theirs.clone())
        )]
    );

    for command in [Command::Start, Command::Restart] {
        let steps = match command {
            Command::Restart => vec![inspected(), copy_call(Call::Stop), copy_call(Call::Restart)],
            Command::Start | Command::Stop | Command::Remove => {
                vec![inspected(), copy_call(Call::Restart)]
            }
        };
        let ran = row(command, CopyRotation::Pending, true, steps).await;
        not_admitted(&ran, "Pending");
        assert_eq!(ran.rotation, Some(CopyRotation::Pending));
        assert_eq!(ran.wants.last(), Some(&started_pending()), "{command:?}");
    }

    let ran = row(Command::Start, CopyRotation::In, true, vec![inspected()]).await;
    assert_eq!(ran.answer.unwrap(), Some(UserStarted::In));
    assert_eq!(ran.wants, [brought_in(None, CopyRotation::In)]);

    let mut fake = Scripted::new(vec![inspected()]).with_copy(
        &machine('a'),
        &container('1'),
        CopyRotation::Held(theirs.clone()),
    );
    let verdict = HealthVerdict::TimedOut {
        deadline_millis: Some(1_000),
        last_check: None,
        oom_killed: false,
        departing: None,
    };
    fake.unhealthy_in.insert(container('1'), verdict.clone());
    let ran = run_command(Command::Start, Recording::of(fake)).await;
    assert_eq!(ran.answer.unwrap(), Some(UserStarted::NotIn(Some(verdict))));
    assert_eq!(ran.rotation, Some(CopyRotation::Held(theirs.clone())));

    for command in [Command::Start, Command::Restart] {
        let ran = row(command, CopyRotation::Out, true, vec![inspected()]).await;
        conflict(&ran);
        assert!(ran.wants.is_empty());
        assert_eq!(ran.rotation, Some(CopyRotation::Out));
    }

    let ran = row(
        Command::Restart,
        CopyRotation::In,
        false,
        vec![inspected(), copy_call(Call::Stop), copy_call(Call::Restart)],
    )
    .await;
    assert_eq!(ran.answer.unwrap(), Some(UserStarted::In));
    assert_eq!(ran.rotation, Some(CopyRotation::In));
    let [held_want, stopped_want, in_want] = ran.wants.as_slice() else {
        panic!("a restart sends three wants: {:?}", ran.wants);
    };
    let ContainerWant::Held { run, .. } = held_want else {
        panic!("a restart holds first: {held_want:?}");
    };
    assert_eq!(held_want, &held(run, CopyRotation::In));
    assert_eq!(stopped_want, &stopped());
    assert_eq!(
        in_want,
        &brought_in(Some(run), CopyRotation::Held(run.clone()))
    );
    assert_eq!(
        ran.fake.moves(),
        [
            Move::To(container('1'), CopyRotation::Held(run.clone())),
            Move::To(container('1'), CopyRotation::In),
        ]
    );

    let ran = row(
        Command::Restart,
        CopyRotation::Held(theirs.clone()),
        false,
        vec![inspected()],
    )
    .await;
    assert_eq!(ran.answer.unwrap(), Some(UserStarted::In));
    assert_eq!(
        ran.wants,
        [brought_in(
            Some(&theirs),
            CopyRotation::Held(theirs.clone())
        )]
    );

    let ran = row(
        Command::Restart,
        CopyRotation::Pending,
        false,
        vec![inspected(), copy_call(Call::Stop), copy_call(Call::Restart)],
    )
    .await;
    not_admitted(&ran, "Pending");
    assert_eq!(ran.rotation, Some(CopyRotation::Pending));
    assert_eq!(ran.wants, [stopped(), started_pending()]);

    for (rotation, was_stopped) in [
        (CopyRotation::In, true),
        (CopyRotation::Held(theirs.clone()), false),
    ] {
        let ran = row(
            Command::Remove,
            rotation.clone(),
            was_stopped,
            vec![inspected(), copy_call(Call::Remove)],
        )
        .await;
        ran.answer.unwrap();
        assert_eq!(ran.rotation, None);
        assert_eq!(ran.wants, [out(rotation), gone()]);
        assert_eq!(
            ran.fake.moves(),
            [
                Move::To(container('1'), CopyRotation::Out),
                Move::Gone(container('1')),
            ]
        );
    }

    for rotation in [CopyRotation::Pending, CopyRotation::Out] {
        let ran = row(
            Command::Remove,
            rotation,
            false,
            vec![inspected(), copy_call(Call::Remove)],
        )
        .await;
        ran.answer.unwrap();
        assert_eq!(ran.rotation, None);
        assert_eq!(ran.wants, [gone()]);
    }

    let fake = Scripted::new(vec![Step(
        Call::Inspect(machine('a'), container('1')),
        Reply::Error(RpcError::not_found("no such container")),
    )]);
    let ran = run_command(Command::Remove, Recording::of(fake)).await;
    ran.answer.unwrap();
    assert!(ran.wants.is_empty());

    for (command, call, want) in [
        (Command::Stop, Call::Stop as fn(_, _) -> _, stopped()),
        (Command::Start, Call::Restart, started_pending()),
        (Command::Remove, Call::Remove, gone()),
    ] {
        let fake = Scripted::new(vec![
            observed_ingress(Call::Inspect(machine('a'), container('1')), running()),
            copy_call(call),
        ]);
        let ran = run_command(command, Recording::of(fake)).await;
        ran.answer.unwrap();
        assert_eq!(ran.wants, [want]);
        assert!(
            ran.fake
                .moves()
                .iter()
                .all(|applied| !matches!(applied, Move::To(..)))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_remove_of_a_container_its_machine_holds_without_a_spec_says_it_stays() {
    let fake = Scripted::new(vec![Step(
        Call::Inspect(machine('a'), container('1')),
        Reply::Error(
            RpcError::not_found(format!(
                "resolved spec not found in machine.db for {}",
                container('1')
            ))
            .with_details(serde_json::json!({ "reason": "no_resolved_spec" })),
        ),
    )]);

    let ran = run_command(Command::Remove, Recording::of(fake)).await;

    let Err(error) = &ran.answer else {
        panic!("the remove answered removed: {:?}", ran.answer);
    };
    assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
    assert_eq!(
        error.details,
        serde_json::json!({ "reason": "no_resolved_spec" })
    );
    assert_eq!(
        error.message,
        format!(
            "Container {} was not removed: Docker on its Server has it, and the Server holds no Resolved Service Spec under its ID.",
            container('1')
        )
    );
    assert_eq!(
        error.cause,
        [format!(
            "resolved spec not found in machine.db for {}",
            container('1')
        )]
    );
    assert!(ran.wants.is_empty());
}

/// After a partial recovery a gen 3 copy runs beside a gen 4 copy that is In. The owner
/// refuses the older copy In, and the user rows of the caller table never retire a
/// copy, so the command names the copy and the rotation it is left in.
#[tokio::test(start_paused = true)]
async fn a_start_or_restart_of_a_copy_older_than_an_in_copy_reports_it_left_unrouted() {
    let theirs = DeploymentLogId::parse("stopped-before").unwrap();
    let newer = container('2');
    for (command, rotation, stopped, steps) in [
        (
            Command::Restart,
            CopyRotation::In,
            false,
            vec![inspected(), copy_call(Call::Stop)],
        ),
        (
            Command::Start,
            CopyRotation::Held(theirs.clone()),
            true,
            vec![inspected()],
        ),
    ] {
        let fake = Scripted::new(steps)
            .with_copy_at(
                &api(),
                &machine('a'),
                &container('1'),
                rotation,
                ployz_core::Gen::new(3),
            )
            .with_copy_at(
                &api(),
                &machine('b'),
                &newer,
                CopyRotation::In,
                ployz_core::Gen::new(4),
            );
        fake.record(container('1'), |recorded| recorded.stopped = stopped);
        let ran = run_command(command, Recording::of(fake)).await;
        let error = ran.answer.as_ref().unwrap_err();
        assert_eq!(error.code, RpcErrorCode::Conflict, "{command:?}: {error:?}");
        assert!(
            error.message.contains(&container('1').to_string())
                && error.message.contains("left Held and not routed"),
            "{command:?} must name the copy it left: {error:?}"
        );
        assert!(
            matches!(ran.rotation, Some(CopyRotation::Held(_))),
            "{command:?}: {:?}",
            ran.rotation
        );
        assert_eq!(ran.fake.rotation(&newer), Some(CopyRotation::In));
    }
}

/// A Server whose daemon is stopped confirms nothing, and a stop asked for the copy
/// to stop. Once the wait for that proxy ends, the stop goes on: the copy is not left
/// running and Held, unrouted everywhere, and a second stop on a copy an earlier one
/// left Held does not wait out the same proxy again (#3995).
#[tokio::test(start_paused = true)]
async fn a_stop_goes_on_when_a_proxy_never_confirms_the_copy_unlisted() {
    let theirs = DeploymentLogId::parse("stopped-before").unwrap();
    for rotation in [CopyRotation::In, CopyRotation::Held(theirs.clone())] {
        let mut fake = Scripted::new(vec![inspected(), copy_call(Call::Stop)]).with_copy(
            &machine('a'),
            &container('1'),
            rotation.clone(),
        );
        fake.acks.insert(machine('b'), Ack::Never);
        let ran = run_command(Command::Stop, Recording::of(fake)).await;
        ran.answer.unwrap();
        let run = match &rotation {
            CopyRotation::Held(run) => run.clone(),
            CopyRotation::Pending | CopyRotation::In | CopyRotation::Out => held_run(&ran.rotation),
        };
        assert_eq!(
            ran.wants,
            [held(&run, rotation.clone()), stopped()],
            "{rotation:?}"
        );
        assert_eq!(ran.rotation, Some(CopyRotation::Held(run)), "{rotation:?}");
    }
}

/// Ctrl-C during the unlisted wait ends the command at once. The copy it withdrew
/// goes back In rather than staying Held with nothing said.
#[tokio::test(start_paused = true)]
async fn a_cancelled_restart_or_stop_brings_the_copy_back_in() {
    for command in [Command::Restart, Command::Stop] {
        let mut fake = Scripted::new(vec![inspected()]).with_copy(
            &machine('a'),
            &container('1'),
            CopyRotation::In,
        );
        fake.acks.insert(machine('b'), Ack::Never);
        let recording = Recording::of(fake);
        let cancellation = CancellationToken::new();
        let cancel = cancellation.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            cancel.cancel();
        });
        let none = || StopOptions {
            signal: None,
            grace_period_seconds: None,
        };
        let begun = tokio::time::Instant::now();
        let error = match command {
            Command::Restart => cleanup::user_restart(
                &recording,
                &machine('a'),
                &container('1'),
                none(),
                &cancellation,
            )
            .await
            .map(drop),
            Command::Stop => {
                cleanup::user_stop(
                    &recording,
                    &machine('a'),
                    &container('1'),
                    none(),
                    &cancellation,
                )
                .await
            }
            Command::Start | Command::Remove => unreachable!(),
        }
        .unwrap_err();

        assert!(begun.elapsed() < cleanup::ACK_WAIT, "{command:?}");
        assert_eq!(
            error.code,
            RpcErrorCode::Unavailable,
            "{command:?}: {error:?}"
        );
        assert!(
            error.message.contains("cancelled") && error.message.contains("back In"),
            "{command:?}: {error:?}"
        );
        recording.fake.assert_done();
        assert_eq!(
            recording.fake.rotation(&container('1')),
            Some(CopyRotation::In)
        );
        assert!(
            !recording
                .wants()
                .iter()
                .any(|want| matches!(want, ContainerWant::Stopped { .. })),
            "{command:?} stopped a copy it never confirmed unlisted"
        );
    }
}

/// The copy is In, running, not stopped, and every live proxy lists it.
fn assert_serving(fake: &Scripted, command: Command) {
    let copy = container('1');
    assert_eq!(fake.rotation(&copy), Some(CopyRotation::In), "{command:?}");
    let service = {
        let copies = fake.copies.lock().unwrap();
        let recorded = copies.get(&copy).unwrap();
        assert!(!recorded.stopped, "{command:?} left the copy stopped");
        recorded.service.clone()
    };
    let routes = fake.routes(&service, false);
    assert!(!routes.is_empty(), "{command:?}");
    for (machine, routed) in routes {
        assert!(
            routed.is_some_and(|routed| routed.contains(&copy)),
            "{command:?}: the proxy on {machine} dropped the copy"
        );
    }
}

fn assert_failed_back_in(ran: &Ran, command: Command) {
    let error = ran.answer.as_ref().unwrap_err();
    assert!(error.message.contains("back In"), "{command:?}: {error:?}");
    assert!(
        !ran.wants
            .iter()
            .any(|want| matches!(want, ContainerWant::Stopped { .. })),
        "{command:?} stopped a copy it never confirmed unlisted"
    );
    assert_serving(&ran.fake, command);
}

/// The Held lands and the route read then fails: the command fails, and the
/// copy it withdrew goes back In rather than staying Held unrouted.
#[tokio::test(start_paused = true)]
async fn a_route_read_error_after_held_brings_the_copy_back_in() {
    for command in [Command::Restart, Command::Stop] {
        let fake = Scripted {
            failed_route_reads: Mutex::new(1),
            ..Scripted::new(vec![inspected()])
        }
        .with_copy(&machine('a'), &container('1'), CopyRotation::In);
        let ran = run_command(command, Recording::of(fake)).await;
        assert_failed_back_in(&ran, command);
    }
}

/// The Held ask lands unanswered and the re-read of the copy fails: whether
/// it landed is unknown, so the copy is brought back In as if it had.
#[tokio::test(start_paused = true)]
async fn an_unanswered_held_ask_whose_re_read_fails_brings_the_copy_back_in() {
    for command in [Command::Restart, Command::Stop] {
        let fake = Scripted {
            unanswered_held: BTreeSet::from([container('1')]),
            ..Scripted::new(vec![
                inspected(),
                failed(Call::Inspect(machine('a'), container('1')), "no answer"),
            ])
        }
        .with_copy(&machine('a'), &container('1'), CopyRotation::In);
        let ran = run_command(command, Recording::of(fake)).await;
        assert_failed_back_in(&ran, command);
    }
}

/// A Machine that refuses the Hold answered before acting, so the copy is as it was.
/// The command gives the refusal alone, with no bring-in and no word on where it left
/// the copy.
#[tokio::test(start_paused = true)]
async fn a_refused_hold_leaves_the_copy_as_it_was_and_says_only_why() {
    for (command, verb) in [(Command::Restart, "restarted"), (Command::Stop, "stopped")] {
        let fake = Scripted {
            refused_held: BTreeSet::from([container('1')]),
            ..Scripted::new(vec![inspected()])
        }
        .with_copy(&machine('a'), &container('1'), CopyRotation::In);
        let ran = run_command(command, Recording::of(fake)).await;
        let error = ran.answer.unwrap_err();
        assert_eq!(error.code.as_str(), "forbidden", "{command:?}: {error:?}");
        assert_eq!(
            error.message,
            format!(
                "Container {} was not {verb}: ployz.restart.device-approval.v2 needs a Device-signed restart approval",
                container('1')
            ),
            "{command:?}"
        );
        assert_eq!(ran.rotation, Some(CopyRotation::In), "{command:?}");
        assert!(
            matches!(ran.wants.as_slice(), [ContainerWant::Held { .. }]),
            "{command:?} sent {:?}",
            ran.wants
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_stop_goes_on_when_a_restore_refused_the_run_that_made_the_copy() {
    let restored = DeploymentLogId::parse("deploy-r").unwrap();
    let fake = Scripted {
        runs_refused_by_restore: Mutex::new(BTreeSet::from([restored.clone()])),
        ..Scripted::new(vec![inspected(), copy_call(Call::Stop)])
    }
    .with_copy(&machine('a'), &container('1'), CopyRotation::Pending)
    .with_deploy(&container('1'), &restored);
    let ran = run_command(Command::Stop, Recording::of(fake)).await;
    ran.answer.unwrap();
    assert_eq!(
        ran.wants,
        [held(&restored, CopyRotation::Pending), stopped()]
    );
    assert_eq!(ran.rotation, Some(CopyRotation::Pending));
}

/// A failed restart or stop reads as the reason, then where the copy was left,
/// however the reason ended: one sentence break, never a doubled or stray one.
#[tokio::test(start_paused = true)]
async fn a_failed_restart_or_stop_and_its_outcome_read_as_sentences() {
    let copy = container('1');
    for (reason, read) in [
        (
            "target Machine RPC timed out",
            "target Machine RPC timed out. It is back In.",
        ),
        (
            "target Machine RPC timed out.",
            "target Machine RPC timed out. It is back In.",
        ),
        ("Stop failed?", "Stop failed? It is back In."),
        ("Stop failed!", "Stop failed! It is back In."),
        ("Stop failed. ", "Stop failed. It is back In."),
        ("Stop failed:", "Stop failed. It is back In."),
        ("", "It is back In."),
    ] {
        let named = if reason.is_empty() { "." } else { ":" };
        let stop_failed = Scripted::new(vec![
            inspected(),
            failed(Call::Stop(machine('a'), copy), reason),
        ])
        .with_copy(&machine('a'), &copy, CopyRotation::In);
        let held_unread = || {
            Scripted {
                unanswered_held: BTreeSet::from([copy]),
                unanswered_reason: reason,
                ..Scripted::new(vec![
                    inspected(),
                    failed(Call::Inspect(machine('a'), copy), "no answer"),
                ])
            }
            .with_copy(&machine('a'), &copy, CopyRotation::In)
        };
        for (command, fake, code, message) in [
            (
                Command::Restart,
                stop_failed,
                RpcErrorCode::Internal,
                read.to_owned(),
            ),
            (
                Command::Restart,
                held_unread(),
                RpcErrorCode::Unavailable,
                format!("Container {copy} was not restarted{named} {read}"),
            ),
            (
                Command::Stop,
                held_unread(),
                RpcErrorCode::Unavailable,
                format!("Container {copy} was not stopped{named} {read}"),
            ),
        ] {
            let ran = run_command(command, Recording::of(fake)).await;
            let error = ran.answer.unwrap_err();
            assert_eq!(error.message, message, "{command:?} {reason:?}");
            assert_eq!(error.code, code, "{command:?} {reason:?}");
        }
    }
}

/// A gen 3 copy left Pending beside an In gen 4 copy is restarted, and named left
/// unrouted with the reason, as start names it.
#[tokio::test(start_paused = true)]
async fn a_restart_of_a_pending_copy_older_than_an_in_copy_reports_it_left_unrouted() {
    let newer = container('2');
    let fake = Scripted::new(vec![
        inspected(),
        copy_call(Call::Stop),
        copy_call(Call::Restart),
    ])
    .with_copy_at(
        &api(),
        &machine('a'),
        &container('1'),
        CopyRotation::Pending,
        ployz_core::Gen::new(3),
    )
    .with_copy_at(
        &api(),
        &machine('b'),
        &newer,
        CopyRotation::In,
        ployz_core::Gen::new(4),
    );
    let ran = run_command(Command::Restart, Recording::of(fake)).await;

    not_admitted(&ran, "Pending");
    assert_eq!(ran.rotation, Some(CopyRotation::Pending));
    assert!(
        !ran.fake
            .copies
            .lock()
            .unwrap()
            .get(&container('1'))
            .unwrap()
            .stopped,
        "the restart left the copy stopped"
    );
    assert_eq!(ran.fake.rotation(&newer), Some(CopyRotation::In));
}

/// A Deploy failed after creating a gen 9 copy on b, which stayed Pending beside
/// the configured gen 8 copies. Stop, start and restart never bring that copy In,
/// so the configured copies keep serving and are never refused as older.
#[tokio::test(start_paused = true)]
async fn stop_start_restart_never_admit_a_failed_deploys_pending_copy() {
    let failed = DeploymentLogId::parse("failed-deploy").unwrap();
    let configured = [
        (machine('a'), container('1')),
        (machine('b'), container('2')),
    ];
    let stray = (machine('b'), container('9'));
    let mut fake = Scripted::new(Vec::new());
    for (machine, copy) in &configured {
        fake = fake.with_copy_at(
            &api(),
            machine,
            copy,
            CopyRotation::In,
            ployz_core::Gen::new(8),
        );
    }
    fake = fake.with_copy_at(
        &api(),
        &stray.0,
        &stray.1,
        CopyRotation::Pending,
        ployz_core::Gen::new(9),
    );
    fake.record(stray.1, |recorded| recorded.deploy = Some(failed.clone()));
    // The stray copy goes first: a Pending sibling keeps the route of the last
    // configured copy, as it would were the stops not concurrent.
    let order = [stray, configured[0], configured[1]];
    let none = || StopOptions {
        signal: None,
        grace_period_seconds: None,
    };
    let script = |calls: &[fn(MachineId, ContainerId) -> Call]| {
        order
            .iter()
            .flat_map(|(machine, copy)| {
                std::iter::once(observed(Call::Inspect(*machine, *copy), running()))
                    .chain(calls.iter().map(|call| ok(call(*machine, *copy))))
            })
            .collect::<Vec<_>>()
    };
    let cancellation = CancellationToken::new();

    *fake.steps.lock().unwrap() = script(&[Call::Stop]).into();
    for (machine, copy) in &order {
        cleanup::user_stop(&fake, machine, copy, none(), &cancellation)
            .await
            .unwrap();
    }
    fake.assert_done();
    assert_eq!(
        fake.rotation(&stray.1),
        Some(CopyRotation::Held(failed.clone()))
    );

    *fake.steps.lock().unwrap() = script(&[Call::Restart]).into();
    let mut started = Vec::new();
    for (machine, copy) in &order {
        started.push(cleanup::user_start(&fake, machine, copy).await);
    }
    assert_ne!(fake.rotation(&stray.1), Some(CopyRotation::In));
    for (_, copy) in &configured {
        assert_eq!(fake.rotation(copy), Some(CopyRotation::In), "{started:?}");
    }
    let skipped = started.first().unwrap().as_ref().unwrap_err();
    assert!(
        skipped.message.contains(&stray.1.to_string()) && skipped.message.contains("not routed"),
        "{skipped:?}"
    );
    fake.assert_done();

    *fake.steps.lock().unwrap() = script(&[Call::Stop, Call::Restart]).into();
    let mut restarted = Vec::new();
    for (machine, copy) in &order {
        restarted.push(cleanup::user_restart(&fake, machine, copy, none(), &cancellation).await);
    }
    fake.assert_done();
    let skipped = restarted.first().unwrap().as_ref().unwrap_err();
    assert!(
        skipped.message.contains(&stray.1.to_string()) && skipped.message.contains("not routed"),
        "{skipped:?}"
    );
    for (result, (_, copy)) in restarted.iter().skip(1).zip(&configured) {
        assert_eq!(result.as_ref().ok(), Some(&UserStarted::In), "{result:?}");
        assert_eq!(fake.rotation(copy), Some(CopyRotation::In));
    }
    assert_ne!(fake.rotation(&stray.1), Some(CopyRotation::In));
    let routes = fake.routes(&api(), false);
    for (machine, routed) in routes {
        let routed = routed.unwrap_or_default();
        assert!(
            configured.iter().all(|(_, copy)| routed.contains(copy)) && !routed.contains(&stray.1),
            "the proxy on {machine} routes {routed:?}"
        );
    }
}

/// Neither Ingress door is ever routed, so a user stop, start or restart runs it as it
/// is: it stays Pending, and nothing says it was left unrouted.
#[tokio::test(start_paused = true)]
async fn user_commands_run_either_ingress_door_unrouted() {
    let (machine, copy) = (machine('a'), container('1'));
    for door in [
        QualifiedService::system_ingress(),
        QualifiedService::system_ingress_holder(),
    ] {
        type Calls = &'static [fn(MachineId, ContainerId) -> Call];
        let commands: [(Command, Calls); 3] = [
            (Command::Stop, &[Call::Stop]),
            (Command::Start, &[Call::Restart]),
            (Command::Restart, &[Call::Stop, Call::Restart]),
        ];
        for (command, calls) in commands {
            let steps = std::iter::once(Step(
                Call::Inspect(machine, copy),
                Reply::ObservedDoor(door.clone(), running()),
            ))
            .chain(calls.iter().map(|call| copy_call(*call)))
            .collect();
            let fake = Scripted::new(steps).with_copy_at(
                &door,
                &machine,
                &copy,
                CopyRotation::Pending,
                ployz_core::Gen::FIRST,
            );
            let ran = run_command(command, Recording::of(fake)).await;
            assert!(ran.answer.is_ok(), "{door} {command:?}: {:?}", ran.answer);
            assert_eq!(
                ran.rotation,
                Some(CopyRotation::Pending),
                "{door} {command:?}"
            );
        }
    }
}

/// A user command whose proxy wait ends unconfirmed or cancelled says so in the sentence
/// its command owns, with the error code the caller exits on.
#[tokio::test(start_paused = true)]
async fn a_user_command_whose_proxy_wait_fails_says_so_word_for_word() {
    let (copy, proxy) = (container('1'), machine('b'));
    let rows = [
        (
            Command::Restart,
            CopyRotation::In,
            false,
            format!(
                "Container {copy} was not restarted: the proxies on {proxy} did not confirm they stopped routing it. It is back In."
            ),
        ),
        (
            Command::Restart,
            CopyRotation::In,
            true,
            format!(
                "Container {copy} was not restarted: the wait for its proxies was cancelled. It is back In."
            ),
        ),
        (
            Command::Stop,
            CopyRotation::In,
            true,
            format!(
                "Container {copy} was not stopped: the wait for its proxies was cancelled. It is back In."
            ),
        ),
        (
            Command::Remove,
            CopyRotation::In,
            false,
            format!(
                "Container {copy} is left running and Out: the proxies on {proxy} did not confirm they stopped routing it."
            ),
        ),
        (
            Command::Remove,
            CopyRotation::In,
            true,
            format!(
                "Container {copy} is left running and Out: the wait for its proxies was cancelled."
            ),
        ),
    ];
    for (command, rotation, cancelled, message) in rows {
        let mut fake =
            Scripted::new(vec![inspected()]).with_copy(&machine('a'), &copy, rotation.clone());
        fake.acks.insert(proxy, Ack::Never);
        let recording = Recording::of(fake);
        let cancellation = CancellationToken::new();
        if cancelled {
            let cancel = cancellation.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(5)).await;
                cancel.cancel();
            });
        }
        let none = || StopOptions {
            signal: None,
            grace_period_seconds: None,
        };
        let error = match command {
            Command::Restart => {
                cleanup::user_restart(&recording, &machine('a'), &copy, none(), &cancellation)
                    .await
                    .map(drop)
            }
            Command::Stop => {
                cleanup::user_stop(&recording, &machine('a'), &copy, none(), &cancellation).await
            }
            Command::Remove => {
                cleanup::user_remove(&recording, &machine('a'), &copy, &cancellation).await
            }
            Command::Start => unreachable!(),
        }
        .unwrap_err();
        assert_eq!(
            error.code,
            RpcErrorCode::Unavailable,
            "{command:?} {rotation:?}"
        );
        assert_eq!(error.message, message, "{command:?} {rotation:?}");
    }
}

fn stopped_partway(run: &DeploymentLogId, new: CopyRotation, steps: Vec<Step>) -> Recording {
    let (machine, old, made) = (machine('a'), container('1'), container('2'));
    let fake = Scripted::new(steps)
        .with_copy(&machine, &old, CopyRotation::Held(run.clone()))
        .with_copy(&machine, &made, new)
        .with_deploy(&made, run)
        .with_handoff(&old, run);
    fake.record(old, |copy| copy.stopped = true);
    Recording::of(fake)
}

fn inspected_stopped() -> Step {
    observed(Call::Inspect(machine('a'), container('1')), exited(0))
}

#[tokio::test(start_paused = true)]
async fn start_restores_a_copy_a_deploy_stopped_partway_rather_than_start_it_beside_the_new_one() {
    let run = DeploymentLogId::parse("stopped-partway").unwrap();
    let steps = vec![
        inspected_stopped(),
        ok(Call::Restore(machine('a'), run.clone())),
    ];

    let ran = run_command(
        Command::Start,
        stopped_partway(&run, CopyRotation::Pending, steps),
    )
    .await;

    assert_eq!(ran.answer.unwrap(), None);
    assert_eq!(ran.handed_back, Some(HandedBack::Restored));
    assert!(
        ran.wants.is_empty(),
        "nothing starts it beside the new copy: {:?}",
        ran.wants
    );
    assert_eq!(ran.rotation, Some(CopyRotation::In));
    assert_eq!(ran.fake.rotation(&container('2')), None);
}

#[tokio::test(start_paused = true)]
async fn start_keeps_a_copy_stopped_once_the_deploy_that_stopped_it_routes_its_new_copy() {
    let run = DeploymentLogId::parse("stopped-partway").unwrap();
    let steps = vec![
        inspected_stopped(),
        ok(Call::Restore(machine('a'), run.clone())),
    ];

    let ran = run_command(
        Command::Start,
        stopped_partway(&run, CopyRotation::In, steps),
    )
    .await;

    assert_eq!(ran.answer.unwrap(), None);
    assert_eq!(ran.handed_back, Some(HandedBack::KeptReplacement));
    assert!(ran.wants.is_empty(), "{:?}", ran.wants);
    assert_eq!(ran.rotation, Some(CopyRotation::Held(run)));
    assert_eq!(ran.fake.rotation(&container('2')), Some(CopyRotation::In));
}

#[tokio::test(start_paused = true)]
async fn a_second_start_leaves_a_copy_stopped_once_its_own_replacement_took_over() {
    let run = DeploymentLogId::parse("stopped-partway").unwrap();
    let (machine, old, made) = (machine('a'), container('1'), container('2'));
    let fake = Scripted::new(vec![
        inspected_stopped(),
        observed(Call::Inspect(machine, made), running()),
    ])
    .with_copy(&machine, &old, CopyRotation::Held(run.clone()))
    .with_copy(&machine, &made, CopyRotation::In)
    .with_deploy(&made, &run);
    fake.record(old, |copy| {
        copy.stopped = true;
        copy.replaced_by = Some(made);
    });

    let ran = run_command(Command::Start, Recording::of(fake)).await;

    assert_eq!(ran.answer.unwrap(), None);
    assert_eq!(ran.handed_back, Some(HandedBack::KeptReplacement));
    assert!(ran.wants.is_empty(), "{:?}", ran.wants);
    assert_eq!(ran.rotation, Some(CopyRotation::Held(run)));
}

#[tokio::test(start_paused = true)]
async fn a_restore_that_fails_starts_nothing_and_says_the_copy_was_not_brought_back() {
    let run = DeploymentLogId::parse("stopped-partway").unwrap();
    let steps = vec![
        inspected_stopped(),
        failed(
            Call::Restore(machine('a'), run.clone()),
            "the Server restarted",
        ),
    ];

    let ran = run_command(
        Command::Start,
        stopped_partway(&run, CopyRotation::Pending, steps),
    )
    .await;

    let error = ran.answer.unwrap_err();
    assert_eq!(
        error.message,
        format!(
            "Container {} was not brought back: the Server restarted",
            container('1')
        )
    );
    assert!(ran.wants.is_empty(), "{:?}", ran.wants);
    assert_eq!(ran.rotation, Some(CopyRotation::Held(run)));
}

fn restarting(steps: Vec<Step>) -> Recording {
    Recording::of(Scripted::new(steps).with_copy(&machine('a'), &container('1'), CopyRotation::In))
}

/// A Service's copies restart in turn, so a restart that ended while another Server's proxy
/// still routed none of this copy would let the next one leave with that proxy's last route.
#[tokio::test(start_paused = true)]
async fn a_restart_ends_only_once_every_proxy_routes_the_copy_again() {
    let steps = || vec![inspected(), copy_call(Call::Stop), copy_call(Call::Restart)];
    for (reads, ends) in [
        (40, UserStarted::In),
        // Silent past the others: passed over, as a Deploy does, well before the full wait.
        (usize::MAX, UserStarted::In),
    ] {
        let mut recording = restarting(steps());
        recording.behind = Mutex::new(Some((machine('b'), reads)));
        let begun = tokio::time::Instant::now();
        let answer = cleanup::user_restart(
            &recording,
            &machine('a'),
            &container('1'),
            StopOptions {
                signal: None,
                grace_period_seconds: None,
            },
            &CancellationToken::new(),
        )
        .await;
        assert_eq!(answer.unwrap(), ends);
        let left = recording.behind.lock().unwrap().unwrap().1;
        if reads == usize::MAX {
            assert!(begun.elapsed() >= cleanup::STRAGGLER_WAIT);
            assert!(begun.elapsed() < cleanup::ACK_WAIT);
        } else {
            assert_eq!(
                left, 0,
                "the restart ended before the proxy routed the copy"
            );
        }
    }
}

/// A Deploy's lease can land between any two of a restart's calls. The copy is already out
/// of service, so the restart waits the lease out and finishes.
#[tokio::test(start_paused = true)]
async fn a_restart_a_deploy_interrupts_finishes_once_its_lease_ends() {
    for from in [1, 2] {
        let mut recording = restarting(vec![
            inspected(),
            copy_call(Call::Stop),
            copy_call(Call::Restart),
        ]);
        recording.lease = Some(Lease {
            from,
            refusals: Mutex::new(90),
            then: |_| {},
        });
        let ran = run_command(Command::Restart, recording).await;
        assert_eq!(ran.answer.unwrap(), Some(UserStarted::In), "from {from}");
        assert_eq!(ran.rotation, Some(CopyRotation::In), "from {from}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_restart_never_puts_back_a_copy_the_deploy_took_out() {
    let mut recording = restarting(vec![inspected(), copy_call(Call::Stop)]);
    recording.lease = Some(Lease {
        from: 2,
        refusals: Mutex::new(5),
        then: |fake| {
            fake.record(container('1'), |copy| copy.rotation = CopyRotation::Out);
        },
    });
    let ran = run_command(Command::Restart, recording).await;
    ran.answer.unwrap_err();
    assert_eq!(ran.rotation, Some(CopyRotation::Out));
}

/// A lease that never ends leaves the copy down, and the answer says so and what to run. One
/// held from the start refuses the withdrawal, so the copy still serves.
#[tokio::test(start_paused = true)]
async fn a_restart_a_lease_outlasts_says_whether_the_copy_is_down() {
    let lease = |from| {
        Some(Lease {
            from,
            refusals: Mutex::new(usize::MAX),
            then: |_| {},
        })
    };
    let mut recording = restarting(vec![inspected(), copy_call(Call::Stop)]);
    recording.lease = lease(2);
    let ran = run_command(Command::Restart, recording).await;
    let error = ran.answer.unwrap_err();
    assert!(
        error
            .message
            .contains("gets no requests until you start or deploy api"),
        "{error:?}"
    );

    for command in [Command::Restart, Command::Stop] {
        let mut recording = restarting(vec![inspected()]);
        recording.lease = lease(0);
        let ran = run_command(command, recording).await;
        let error = ran.answer.unwrap_err();
        assert!(!error.message.contains("Held"), "{command:?}: {error:?}");
        assert_eq!(ran.rotation, Some(CopyRotation::In), "{command:?}");
        assert_eq!(ran.wants.len(), 1, "{command:?}");
    }
}
