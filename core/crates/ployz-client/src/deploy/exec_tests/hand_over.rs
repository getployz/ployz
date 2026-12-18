//! A Volume's Move: A fences its copy for B alone before B's final pull and landing, and
//! a fence A refuses ends the Move before anything is pulled or landed.

use ployz_core::mirror::{VolumeMirror, VolumeMirrors};
use ployz_core::{HandOver, SlotId, Snapshot, SnapshotGuid, SwitchError, VolumeBirth};

use super::*;

const SLOT: SlotId = SlotId::new(7);

fn born() -> ResolvedServiceSpec {
    let mut spec = provisioned_spec_born(Some(VolumeBirth {
        namespace: test_namespace(),
        name: "data".into(),
        made_at: ployz_core::authority::Timestamp::now(),
        nonce: ployz_core::BirthNonce::from_bytes([1; 16]),
        adopts: None,
        first_on: Some(machine('1')),
        restored: false,
    }));
    spec.update.order = UpdateOrder::StopFirst;
    spec
}

fn volume(spec: &ResolvedServiceSpec) -> DockerVolumeName {
    spec.volume_graph()
        .mounted_volumes()
        .find_map(|volume| volume.source.docker_volume_name().cloned())
        .unwrap()
}

/// B's Mirror, as A's list and each pull answer it: whole at one point, nothing pulling.
fn mirrored(to: MachineId) -> Step {
    Step(
        Call::Mirror(machine('1'), Mirrored::Pull),
        Reply::Mirrors(VolumeMirrors::Mirrors {
            mirrors: vec![VolumeMirror {
                to,
                slot: SLOT,
                newest: Some(Snapshot {
                    name: "w-0-1".parse().unwrap(),
                    guid: SnapshotGuid::new(42),
                    created_unix_seconds: 1,
                }),
                copying: None,
                pulling: None,
                failure: None,
                silent: None,
                size_bytes: None,
            }],
            usage: None,
            left: Vec::new(),
        }),
    )
}

fn listed(to: MachineId) -> Step {
    let Step(_, reply) = mirrored(to);
    Step(Call::Mirror(machine('1'), Mirrored::List), reply)
}

fn answered(call: Call, mirrors: VolumeMirrors) -> Step {
    Step(call, Reply::Mirrors(mirrors))
}

/// The Move of `api`'s Volume from Server 1 to Server 2, and its client.
fn moving(steps: Vec<Step>) -> (Vec<DeployOperation>, Scripted) {
    let (from, to) = (machine('1'), machine('2'));
    let (old, spec) = (container('a'), born());
    let data = volume(&spec);
    let plan = vec![DeployOperation::ReplaceContainer(ReplacementOperation {
        machine_id: to,
        old_container_id: old,
        spec: spec.clone(),
        skip_health_monitor: true,
        hand_over: Some(HandOver {
            from,
            old_volume: data.clone(),
            new_volume: data,
            max_downtime_secs: 3600,
            keep_mirror: false,
            prepare: None,
        }),
    })];
    let mut client = Scripted::new(steps).with_copy(&from, &old, CopyRotation::In);
    client.observed_specs.insert(old, spec);
    (plan, client)
}

async fn run(plan: &[DeployOperation], client: &Scripted) -> DeployOutcome<ExecutionError> {
    let groups = crate::deploy::planning::test_groups(plan);
    super::super::execute_operation_sequence(
        &crate::deploy::DeployPlan::for_execution_test_with_groups(
            plan.to_vec(),
            test_namespace(),
            groups,
        ),
        &run_id(),
        client,
        &CancellationToken::new(),
        None,
    )
    .await
}

/// The Mirror asks the Move made, in order.
fn asked(steps: &[Step]) -> Vec<Call> {
    steps
        .iter()
        .map(|Step(call, _)| call)
        .filter(|call| matches!(call, Call::Mirror(..)))
        .cloned()
        .collect()
}

// Catches a Move that pulls or lands before A's copy is fenced for B: a pull from an
// unfenced root can miss writes, and a landing before the fence makes two writers.
#[tokio::test]
async fn a_move_fences_the_old_copy_for_its_destination_before_the_final_pull_and_landing() {
    let (from, to, old, new) = (machine('1'), machine('2'), container('a'), container('b'));
    let steps = vec![
        listed(to),
        mirrored(to),
        observed(Call::Inspect(from, old), running()),
        mirrored(to),
        ok(Call::Stop(from, old)),
        answered(
            Call::Mirror(from, Mirrored::Fence(to)),
            VolumeMirrors::Fenced,
        ),
        mirrored(to),
        answered(Call::Mirror(to, Mirrored::Land), VolumeMirrors::Landed),
        created(Call::Run(to, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(from, old), exited(0)),
        ok(Call::Remove(from, old)),
    ];
    let order = asked(&steps);
    let (plan, client) = moving(steps);

    let outcome = run(&plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let fence = order
        .iter()
        .position(|call| *call == Call::Mirror(from, Mirrored::Fence(to)))
        .unwrap();
    assert_eq!(
        order.get(fence + 1..),
        Some(
            &[
                Call::Mirror(from, Mirrored::Pull),
                Call::Mirror(to, Mirrored::Land)
            ][..]
        ),
        "the final pull and the landing come after the fence"
    );
    client.assert_done();
}

// Catches a Move that goes on after A refused to fence its copy for B, as A does once
// another Move fenced it for another Server: a pull or landing then would make B a second
// writer beside that Server.
#[tokio::test]
async fn a_refused_fence_ends_the_move_before_any_pull_or_landing() {
    let (from, to, old) = (machine('1'), machine('2'), container('a'));
    let (plan, client) = moving(vec![
        listed(to),
        mirrored(to),
        observed(Call::Inspect(from, old), running()),
        mirrored(to),
        ok(Call::Stop(from, old)),
        Step(
            Call::Mirror(from, Mirrored::Fence(to)),
            Reply::Error(SwitchError::Precondition.rpc_error(
                "Volume data is already fenced on this Server for a move to 3333, not 2222",
            )),
        ),
    ]);

    let outcome = run(&plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    client.assert_done();
}
