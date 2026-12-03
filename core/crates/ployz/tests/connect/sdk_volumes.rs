//! Façade tests for Cloud session volume removal.

use std::time::Duration;

use ployz::sdk;
use ployz_core::{
    DESCRIBE_CONTRACT_CAPABILITY, DockerVolumeId, DockerVolumeName, MachineId,
    MembershipObservation, RemoveVolumesRequest, RpcErrorCode, VOLUME_KEEP_WRITTEN_CAPABILITY,
    VolumeRemoval, VolumeRemovalOutcome,
};
use tokio::time::timeout;

use super::support::{DescribeOutcome, DiscoveryService, SwitchFailure, machine, machine_id};
use super::unix_session::{self, UnixSession};

#[tokio::test]
async fn removal_outcomes_retain_each_volume_identity() {
    let (client, _session, _machine) = volume_session().await;
    let result = client
        .remove_volumes(remove(
            [
                volume('b', "logs"),
                volume('a', "data"),
                volume('b', "data"),
                volume('a', "busy"),
                volume('c', "logs"),
                volume('c', "data"),
            ],
            false,
        ))
        .await
        .unwrap();
    let wire = serde_json::to_value(result).unwrap();
    let outcomes = wire
        .as_array()
        .expect("one outcome per requested Docker Volume");
    assert_eq!(outcomes.len(), 6);
    for (machine, name, status) in [
        ('b', "logs", "failed"),
        ('a', "data", "removed"),
        ('b', "data", "failed"),
        ('a', "busy", "failed"),
        ('c', "logs", "omitted"),
        ('c', "data", "omitted"),
    ] {
        let outcome = outcomes
            .iter()
            .find(|entry| entry["id"] == serde_json::to_value(volume(machine, name)).unwrap())
            .unwrap();
        assert_eq!(
            outcome
                .pointer("/outcome/status")
                .and_then(serde_json::Value::as_str),
            Some(status)
        );
        if machine == 'b' {
            assert_eq!(
                outcome
                    .pointer("/outcome/error/message")
                    .and_then(serde_json::Value::as_str),
                Some("target unavailable")
            );
        }
    }
}

#[tokio::test]
async fn remove_volumes_destroys_named_volumes_on_a_live_machine() {
    let (client, _session, _machine) = volume_session().await;

    let result = client
        .remove_volumes(remove([volume('a', "data")], false))
        .await
        .unwrap();

    assert_eq!(
        result,
        vec![VolumeRemoval {
            id: volume('a', "data"),
            outcome: VolumeRemovalOutcome::Removed
        }]
    );
    assert!(
        client
            .about()
            .await
            .unwrap()
            .supports(DESCRIBE_CONTRACT_CAPABILITY)
    );
}

#[tokio::test]
async fn remove_volumes_keeps_successes_when_another_machine_fails() {
    let (client, _session, _machine) = volume_session().await;

    let result = client
        .remove_volumes(remove([volume('a', "data"), volume('b', "data")], false))
        .await
        .unwrap();

    let [success, failure] = result.as_slice() else {
        panic!("expected two volume outcomes: {result:?}")
    };
    assert_eq!(
        success,
        &VolumeRemoval {
            id: volume('a', "data"),
            outcome: VolumeRemovalOutcome::Removed
        }
    );
    assert_eq!(failure.id, volume('b', "data"));
    assert!(
        matches!(&failure.outcome, VolumeRemovalOutcome::Failed { error } if error.code == RpcErrorCode::Unavailable)
    );
}

#[tokio::test]
async fn remove_volumes_treats_not_found_as_success() {
    let (client, _session, _machine) = volume_session().await;

    let result = client
        .remove_volumes(remove([volume('a', "data"), volume('a', "missing")], false))
        .await
        .unwrap();

    assert_eq!(
        result,
        ["data", "missing"].map(|name| VolumeRemoval {
            id: volume('a', name),
            outcome: VolumeRemovalOutcome::Removed
        })
    );
}

#[tokio::test]
async fn remove_volumes_force_is_off_by_default() {
    let (client, _session, _machine) = volume_session().await;

    let blocked = client
        .remove_volumes(remove([volume('a', "busy")], false))
        .await
        .unwrap();
    let [failure] = blocked.as_slice() else {
        panic!("expected one volume outcome: {blocked:?}")
    };
    assert_eq!(failure.id, volume('a', "busy"));
    assert!(
        matches!(&failure.outcome, VolumeRemovalOutcome::Failed { error } if error.code == RpcErrorCode::Conflict)
    );

    let forced = client
        .remove_volumes(remove([volume('a', "busy")], true))
        .await
        .unwrap();
    assert_eq!(
        forced,
        vec![VolumeRemoval {
            id: volume('a', "busy"),
            outcome: VolumeRemovalOutcome::Removed
        }]
    );
}

#[tokio::test]
async fn remove_volumes_omits_machines_that_do_not_invite_rpc() {
    let description = advertised_description();
    let session = UnixSession::start().await;
    let mut service = DiscoveryService::new(description.clone());
    let mut down = machine('c', "down");
    down.membership = MembershipObservation::Down;
    service.machines = vec![machine('a', "one"), machine('b', "two"), down];
    let _machine = session.spawn_machine(description.machine_id, service).await;
    let client = unix_session::connect(&session.directory, description.machine_id.as_str())
        .await
        .unwrap();

    let result = client
        .remove_volumes(remove(
            [
                volume('a', "data"),
                volume('c', "data"),
                volume('c', "logs"),
            ],
            false,
        ))
        .await
        .unwrap();

    assert_eq!(
        result,
        vec![
            VolumeRemoval {
                id: volume('a', "data"),
                outcome: VolumeRemovalOutcome::Removed
            },
            VolumeRemoval {
                id: volume('c', "data"),
                outcome: VolumeRemovalOutcome::Omitted
            },
            VolumeRemoval {
                id: volume('c', "logs"),
                outcome: VolumeRemovalOutcome::Omitted
            },
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn timed_out_removal_retains_identity_and_unknown_completion() {
    // The Client owns this deadline; other tests cover the Session adapter.
    let mut service = DiscoveryService::new(advertised_description());
    service.machines = vec![machine('a', "one"), machine('b', "two")];
    let (mut client, server, _) = super::support::connected_client(service).await;
    let outcomes = timeout(
        Duration::from_secs(15),
        client.remove_volumes(remove([volume('a', "slow"), volume('a', "data")], false)),
    )
    .await
    .expect("removal attempt is bounded")
    .unwrap();
    let [slow, data] = outcomes.as_slice() else {
        panic!("expected both volume outcomes: {outcomes:?}")
    };
    assert_eq!(slow.id, volume('a', "slow"));
    let VolumeRemovalOutcome::Failed { error } = &slow.outcome else {
        panic!("timeout is not removal or omission: {slow:?}")
    };
    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(error.message, "target Machine stopped making progress");
    assert_eq!(
        data,
        &VolumeRemoval {
            id: volume('a', "data"),
            outcome: VolumeRemovalOutcome::Removed
        }
    );
    server.abort();
}

#[tokio::test]
async fn remove_volumes_after_close_is_unavailable() {
    let (client, _session, _machine) = volume_session().await;
    client.close().await;
    let error = client
        .remove_volumes(remove([volume('a', "data")], false))
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Unavailable);
}

#[tokio::test]
async fn a_volume_switch_the_target_never_answered_may_have_reached_it() {
    let (client, _session, _machine) =
        switch_session(machine_id('b'), SwitchFailure::Unanswered).await;
    let failure = client
        .volume_switch(machine_id('b').as_str(), set_volume_copy())
        .await
        .unwrap_err();
    assert!(failure.unanswered, "{failure}");
}

#[tokio::test]
async fn a_volume_switch_whose_dial_to_the_target_failed_never_reached_it() {
    let (client, _session, _machine) =
        switch_session(machine_id('b'), SwitchFailure::Undialed).await;
    let failure = client
        .volume_switch(machine_id('b').as_str(), set_volume_copy())
        .await
        .unwrap_err();
    assert_eq!(failure.error.code, RpcErrorCode::Unavailable);
    assert!(!failure.unanswered, "{failure}");
}

#[tokio::test(start_paused = true)]
async fn a_volume_switch_that_outlives_its_deadline_may_have_reached_it() {
    let (client, _session, _machine) = switch_session(machine_id('b'), SwitchFailure::Hangs).await;
    let failure = client
        .volume_switch(machine_id('b').as_str(), set_volume_copy())
        .await
        .unwrap_err();
    assert_eq!(failure.error.message, "target Machine RPC timed out");
    assert!(failure.unanswered, "{failure}");
}

#[tokio::test]
async fn a_volume_switch_closed_after_the_target_took_it_may_have_reached_it() {
    let taken = std::sync::Arc::new(tokio::sync::Notify::new());
    let (client, _session, _machine) =
        switch_session(machine_id('b'), SwitchFailure::Taken(taken.clone())).await;
    let switching = tokio::spawn({
        let client = client.clone();
        async move {
            client
                .volume_switch(machine_id('b').as_str(), set_volume_copy())
                .await
        }
    });
    taken.notified().await;
    client.close().await;
    let failure = switching.await.unwrap().unwrap_err();
    assert_eq!(failure.error.message, "client is closed");
    assert!(failure.unanswered, "{failure}");
}

#[tokio::test]
async fn a_volume_switch_on_a_closed_session_is_never_sent() {
    let (client, _session, _machine) = switch_session(machine_id('b'), SwitchFailure::Hangs).await;
    client.close().await;
    let failure = client
        .volume_switch(machine_id('b').as_str(), set_volume_copy())
        .await
        .unwrap_err();
    assert!(!failure.unanswered, "{failure}");
}

#[tokio::test]
async fn a_volume_switch_the_target_refused_unavailable_is_answered() {
    let refusal = SwitchFailure::Refused(tonic::Status::unavailable("not participating"));
    let (client, _session, _machine) = switch_session(machine_id('b'), refusal).await;
    let failure = client
        .volume_switch(machine_id('b').as_str(), set_volume_copy())
        .await
        .unwrap_err();
    assert_eq!(failure.error.code, RpcErrorCode::Unavailable);
    assert!(!failure.unanswered, "{failure}");
}

#[tokio::test]
async fn machine_supports_answers_what_the_target_describes_not_the_entry() {
    let keeps = described_with(&[DESCRIBE_CONTRACT_CAPABILITY, VOLUME_KEEP_WRITTEN_CAPABILITY]);
    let session = UnixSession::start().await;
    let mut service = DiscoveryService::new(keeps.clone());
    service.machines = vec![machine('a', "one"), machine('b', "two")];
    service.descriptions.insert(machine_id('a'), keeps.clone());
    service.descriptions.insert(
        machine_id('b'),
        described_with(&[DESCRIBE_CONTRACT_CAPABILITY]),
    );
    let describes = service.describe_outcomes.clone();
    let _machine = session.spawn_machine(keeps.machine_id, service).await;
    let client = unix_session::connect(&session.directory, keeps.machine_id.as_str())
        .await
        .unwrap();

    for (target, expected) in [('a', true), ('b', false)] {
        let supports = client
            .machine_supports(machine_id(target).as_str(), VOLUME_KEEP_WRITTEN_CAPABILITY)
            .await
            .unwrap();
        assert_eq!(supports, expected, "Machine {target}");
    }

    describes
        .lock()
        .unwrap()
        .push_back(DescribeOutcome::Status(tonic::Status::unavailable(
            "target unavailable",
        )));
    let error = client
        .machine_supports(machine_id('a').as_str(), VOLUME_KEEP_WRITTEN_CAPABILITY)
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Unavailable);
}

#[tokio::test]
async fn node_smoke_covers_successful_and_partial_volume_removal() {
    let description = advertised_description();
    let session = UnixSession::start().await;
    let mut service = DiscoveryService::new(description.clone());
    service.machines = vec![
        machine('a', "one"),
        machine('b', "two"),
        machine('c', "three"),
    ];
    service
        .set_volume_copy_failures
        .insert(machine_id('a'), SwitchFailure::Unanswered);
    service
        .set_volume_copy_failures
        .insert(machine_id('c'), SwitchFailure::Undialed);
    let _machine = session.spawn_machine(description.machine_id, service).await;
    session
        .assert_sdk_script(
            "node_volumes.js",
            description.machine_id,
            &[
                ("PLOYZ_MACHINE_A", machine_id('a').as_str()),
                ("PLOYZ_MACHINE_B", machine_id('b').as_str()),
                ("PLOYZ_MACHINE_C", machine_id('c').as_str()),
            ],
        )
        .await;
}

async fn volume_session() -> (sdk::Session, UnixSession, super::unix_session::FakeMachine) {
    let description = advertised_description();
    let session = UnixSession::start().await;
    let mut service = DiscoveryService::new(description.clone());
    service.machines = vec![machine('a', "one"), machine('b', "two")];
    let machine = session.spawn_machine(description.machine_id, service).await;
    let client = unix_session::connect(&session.directory, description.machine_id.as_str())
        .await
        .unwrap();
    (client, session, machine)
}

async fn switch_session(
    target: MachineId,
    failure: SwitchFailure,
) -> (sdk::Session, UnixSession, super::unix_session::FakeMachine) {
    let description = advertised_description();
    let session = UnixSession::start().await;
    let mut service = DiscoveryService::new(description.clone());
    service.machines = vec![machine('a', "one"), machine('b', "two")];
    service.set_volume_copy_failures.insert(target, failure);
    let machine = session.spawn_machine(description.machine_id, service).await;
    let client = unix_session::connect(&session.directory, description.machine_id.as_str())
        .await
        .unwrap();
    (client, session, machine)
}

fn set_volume_copy() -> serde_json::Value {
    serde_json::json!({
        "command": "set_volume_copy",
        "payload": { "name": "data", "expect": { "kind": "none" }, "want": { "kind": "forget" } },
    })
}

fn advertised_description() -> ployz_core::ContractDescription {
    described_with(&[DESCRIBE_CONTRACT_CAPABILITY])
}

fn described_with(capabilities: &[&str]) -> ployz_core::ContractDescription {
    ployz_core::ContractDescription {
        attest: None,
        machine_id: MachineId::parse("0123456789abcdef0123456789abcdef").unwrap(),
        protocol_major: ployz_core::PROTOCOL_MAJOR,
        daemon_version: "do-not-branch-on-me".into(),
        capabilities: capabilities
            .iter()
            .map(|capability| {
                ployz_core::CapabilityName::parse(*capability)
                    .expect("catalogued capability names are valid")
            })
            .collect(),
        sealing: None,
    }
}

fn remove<const N: usize>(volumes: [DockerVolumeId; N], force: bool) -> RemoveVolumesRequest {
    RemoveVolumesRequest {
        volumes: volumes.into_iter().map(Into::into).collect(),
        force,
    }
}

fn volume(machine: char, name: &str) -> DockerVolumeId {
    DockerVolumeId {
        machine_id: machine_id(machine),
        name: DockerVolumeName::parse(name).unwrap(),
    }
}
