#![expect(clippy::disallowed_methods, reason = "tests spawn their own fixtures")]

use ployz_core::labels;
use ployz_core::{ServiceId, ServiceName};
use std::{sync::Arc, time::Duration};

use futures_util::StreamExt;
use ployz_core::{
    ContainerId, ExecConfig, ExecOptions, ExecRequestFrame, ExecResponseFrame, LiveLogTarget,
    LogBody, LogEntry, LogsOptions, MachineName, MachineRpcClient, OpaquePayload, TailLogsRequest,
    op,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tonic::{Request, Status, transport::Server};

use ployz_core::{ContainerKind, Namespace, ResolvedServiceSpec};
use ployzd_core::docker::{ContainerRuntime, LocalDocker, MachineSpecStore};
use ployzd_core::test_dir::TestDir;

static DOCKER_NETWORK_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const TEST_GATEWAY: ployz_core::MachineGateway =
    ployz_core::MachineGateway(std::net::Ipv4Addr::new(10, 210, 0, 1));

async fn ensure_ployz_network(docker: &bollard::Docker) -> bool {
    match docker
        .inspect_network(ployzd_core::network::DOCKER_NETWORK_NAME, None)
        .await
    {
        Ok(_) => false,
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) => {
            docker
                .create_network(bollard::models::NetworkCreateRequest {
                    name: ployzd_core::network::DOCKER_NETWORK_NAME.into(),
                    ..Default::default()
                })
                .await
                .unwrap();
            true
        }
        Err(error) => panic!("failed to inspect Ployz Docker network: {error}"),
    }
}

async fn cleanup_ployz_network(docker: &bollard::Docker, created: bool) {
    if created {
        docker
            .remove_network(ployzd_core::network::DOCKER_NETWORK_NAME)
            .await
            .unwrap();
    }
}

fn fixture_spec(service_id: &ServiceId, service_name: &ServiceName) -> ResolvedServiceSpec {
    serde_json::from_value(serde_json::json!({
        "service_id": service_id,
        "name": service_name,
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": {
            "image": "alpine:3.23.3",
            "environment": { "TOKEN": "service-secret" },
            "pull_policy": "missing"
        },
        "pre_deploy": {
            "command": ["true"],
            "environment": { "TOKEN": "hook-secret" }
        }
    }))
    .unwrap()
}
use crate::machine_api::MachineApi;

#[tokio::test]
async fn exec_forwards_output_while_docker_inspection_is_pending() {
    let root = TestDir::new("ployzd-docker-observer");
    let docker_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let docker_address = docker_listener.local_addr().unwrap();
    let (release_inspection, inspection_released) = tokio::sync::oneshot::channel();
    let container_id = ContainerId::parse("a".repeat(64)).unwrap();
    let spec = ployzd_core::docker::test_support::spec_with_sources(vec![]);
    let init = Sleep::spawn();
    let managed = serde_json::json!({
        "Id": container_id.as_str(),
        "State": {"Pid": init.0.id()},
        "Config": {"Labels": {
            labels::MANAGED: "",
            labels::NAMESPACE: "app",
            labels::SERVICE_ID: spec.service_id.to_string(),
            labels::SERVICE_NAME: spec.name.to_string(),
        }},
    })
    .to_string();
    let docker_server = tokio::spawn(async move {
        let mut inspect_container = accept_docker_request(&docker_listener).await;
        inspect_container
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{managed}",
                    managed.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(inspect_container);
        let mut create = accept_docker_request(&docker_listener).await;
        create
            .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"Id\":\"slow\"}")
            .await
            .unwrap();
        drop(create);
        let mut hijack = accept_docker_request(&docker_listener).await;
        hijack
            .write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n",
            )
            .await
            .unwrap();
        let mut inspect = accept_docker_request(&docker_listener).await;
        hijack
            .write_all(b"\x01\0\0\0\0\0\0\x04out\n\x02\0\0\0\0\0\0\x04err\n")
            .await
            .unwrap();
        inspection_released.await.unwrap();
        // Docker names the exited process. Without a PID the watch would judge the end by
        // the test runner's cgroup, which other tests start processes in.
        let exited = format!(r#"{{"Running":false,"ExitCode":7,"Pid":{UNUSABLE_PID}}}"#);
        inspect
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{exited}",
                    exited.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    });
    let docker = bollard::Docker::connect_with_http(
        &format!("http://{docker_address}"),
        5,
        bollard::API_DEFAULT_VERSION,
    )
    .unwrap();
    let machine_store = ployzd_core::machine::LocalMachineStore::open(&root.0).unwrap();
    let specs = MachineSpecStore::open(root.0.join("machine.db"))
        .await
        .unwrap();
    specs.put(&container_id, None, &spec, None).await.unwrap();
    let runtime = ContainerRuntime::new(
        LocalDocker::from_client(docker, format!("tcp://{docker_address}")),
        specs,
    );
    let owner = ployzd_core::machine::RecordOwner::spawn(machine_store).unwrap();
    let api = MachineApi::builder(owner.clone())
        .with_local(ployzd_core::machine::LocalMachine::new(owner).with_containers(Some(runtime)))
        .build();
    let socket_dir = tempfile::tempdir().unwrap();
    let (mut client, server) = crate::machine_api::test_socket::served(
        api,
        &crate::machine_api::test_socket::socket_in(socket_dir.path()),
    )
    .await;
    let config = exec_config(&container_id, ["sh"], false);
    let mut output = client
        .exec(Request::new(tokio_stream::iter([config])))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
        ExecResponseFrame::ExecId("slow".into())
    );
    let frames = tokio::time::timeout(Duration::from_secs(2), async {
        let stdout = output.message().await.unwrap().unwrap();
        let stderr = output.message().await.unwrap().unwrap();
        [
            ExecResponseFrame::decode(&stdout).unwrap(),
            ExecResponseFrame::decode(&stderr).unwrap(),
        ]
    })
    .await;
    release_inspection.send(()).unwrap();
    docker_server.await.unwrap();
    assert_eq!(
        frames.expect("exec output stalled behind the pending Docker inspection"),
        [
            ExecResponseFrame::Stdout(b"out\n".to_vec()),
            ExecResponseFrame::Stderr(b"err\n".to_vec()),
        ]
    );
    assert_eq!(
        ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
        ExecResponseFrame::Exit(7)
    );
    assert!(output.message().await.unwrap().is_none());
    server.abort();
}

#[tokio::test]
async fn an_exec_whose_client_goes_away_stops_its_command() {
    use std::os::unix::process::ExitStatusExt as _;
    let status = abandoned_exec(false).await;
    assert_eq!(
        status.signal(),
        Some(rustix::process::Signal::TERM.as_raw())
    );
}

#[tokio::test]
async fn an_exec_still_writing_when_its_client_goes_away_stops_its_command() {
    use std::os::unix::process::ExitStatusExt as _;
    let status = abandoned_exec(true).await;
    assert_eq!(
        status.signal(),
        Some(rustix::process::Signal::TERM.as_raw())
    );
}

/// Run an exec whose command is a local `sleep`, writing output the client never
/// reads when `noisy`, then drop the client; how the command ended.
async fn abandoned_exec(noisy: bool) -> std::process::ExitStatus {
    let root = TestDir::new("ployzd-exec-abandoned");
    let command = ExecCommand::default();
    let start = if noisy {
        ExecStart::Noisy
    } else {
        ExecStart::Attached
    };
    let (runtime, container_id, docker_server) = exec_runtime(&root, &command, start).await;
    let machine_store =
        ployzd_core::machine::LocalMachineStore::open(root.0.join("machine")).unwrap();
    let owner = ployzd_core::machine::RecordOwner::spawn(machine_store).unwrap();
    let api = MachineApi::builder(owner.clone())
        .with_local(ployzd_core::machine::LocalMachine::new(owner).with_containers(Some(runtime)))
        .build();
    let socket_dir = tempfile::tempdir().unwrap();
    let (mut client, server) = crate::machine_api::test_socket::served(
        api,
        &crate::machine_api::test_socket::socket_in(socket_dir.path()),
    )
    .await;
    let mut output = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            false,
        )])))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
        ExecResponseFrame::ExecId("slow".into())
    );
    // An interrupted `ployz exec -T` goes away without the command's exit.
    drop(output);
    drop(client);

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = command.exited() {
            break status;
        }
        if std::time::Instant::now() > deadline {
            panic!("the exec's command outlived its client");
        }
        // real-wait: the command is a separate process, and its exit signals nothing in-process.
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    docker_server.abort();
    server.abort();
    status
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_devices_exec_has_stopped_when_its_removal_returns() {
    removed_devices_exec(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_devices_detached_exec_has_stopped_when_its_removal_returns() {
    removed_devices_exec(true).await;
}

/// A Device whose key also holds Cloud's slot runs a command in a Service's Container,
/// detached when `detach`, then its Device is removed: the command has stopped by the time
/// `device rm` returns, and the client's stream has ended.
async fn removed_devices_exec(detach: bool) {
    {
        let root = TestDir::new("ployzd-exec-removed-device");
        let command = ExecCommand::default();
        let start = if detach {
            ExecStart::Detached
        } else {
            ExecStart::Attached
        };
        let (runtime, container_id, docker_server) = exec_runtime(&root, &command, start).await;
        let mut store =
            ployzd_core::machine::test_support::founder(&root.0.join("machine"), "exec");
        let device = ployzd_core::machine::test_support::device_in_two_slots(&mut store);
        let owner = ployzd_core::machine::RecordOwner::spawn(store).unwrap();
        let local = ployzd_core::machine::LocalMachine::new(owner).with_containers(Some(runtime));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(
            Server::builder()
                .add_routes(crate::machine_api::device_routes(
                    crate::machine_api::MachineService::over(local.clone()),
                    device.into(),
                ))
                .serve_with_incoming(TcpListenerStream::new(listener)),
        );
        let mut client = MachineRpcClient::connect(format!("http://{address}"))
            .await
            .unwrap();
        let mut output = client
            .exec(Request::new(tokio_stream::iter([exec_config(
                &container_id,
                ["sleep", "300"],
                detach,
            )])))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(
            ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
            ExecResponseFrame::ExecId("slow".into())
        );

        local
            .clone()
            .on_local_socket()
            .set_device(ployz_core::SetDeviceRequest::Remove {
                code: device.code(),
            })
            .await
            .unwrap();

        assert!(
            command.exited().is_some(),
            "a {} exec's command still runs once its Device's removal returned",
            if detach { "detached" } else { "attached" }
        );
        let rest = tokio::time::timeout(Duration::from_secs(10), async {
            let mut frames = Vec::new();
            while let Ok(Some(frame)) = output.message().await {
                frames.push(ExecResponseFrame::decode(&frame).unwrap());
            }
            frames
        })
        .await
        .expect("the exec's stream ends once its command stopped");
        assert!(
            !rest
                .iter()
                .any(|frame| matches!(frame, ExecResponseFrame::Stdout(_))),
            "{rest:?}"
        );
        docker_server.abort();
        server.abort();
    }
}

/// A Device whose key also holds Cloud's slot starts a detached exec and goes away while
/// Docker starts it. The command Docker started is still the Device's: removing the Device
/// stops it before `device rm` returns.
#[tokio::test(flavor = "multi_thread")]
async fn a_detached_exec_whose_caller_left_mid_start_stops_with_its_device() {
    let root = TestDir::new("ployzd-exec-left-mid-start");
    let command = ExecCommand::default();
    let reached = Arc::new(tokio::sync::Notify::new());
    let permit = Arc::new(tokio::sync::Semaphore::new(0));
    let stalls = Stalls {
        start: Some((Arc::clone(&reached), Arc::clone(&permit))),
        ..Stalls::default()
    };
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Detached, stalls).await;
    let left = Arc::new(tokio::sync::Notify::new());
    let (local, device, address, server) =
        device_exec_server_noting(&root, runtime, Some(Arc::clone(&left))).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let call = tokio::spawn(async move {
        client
            .exec(Request::new(tokio_stream::iter([exec_config(
                &container_id,
                ["sleep", "300"],
                true,
            )])))
            .await
    });
    reached.notified().await;
    call.abort();
    let _ = call.await;
    // The server dropped the call's handler once the client's reset arrived.
    left.notified().await;
    permit.add_permits(1);

    local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await
        .unwrap();

    assert!(
        command.exited().is_some(),
        "a detached exec whose caller left mid-start still runs once its Device's removal returned"
    );
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot runs a command Docker never answers about, so
/// its process is never seen, and the Device is removed. `device rm` returns within its bound
/// and says the exec didn't confirm it stopped, rather than that it did.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_says_when_docker_cannot_confirm_an_exec_stopped() {
    let root = TestDir::new("ployzd-exec-unconfirmed");
    let command = ExecCommand::default();
    let stalls = Stalls::default();
    stalls
        .inspect
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Attached, stalls.clone()).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let mut output = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            false,
        )])))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
        ExecResponseFrame::ExecId("slow".into())
    );

    let removed = tokio::time::timeout(
        ployzd_core::machine::STOP_WITHIN,
        local
            .on_local_socket()
            .set_device(ployz_core::SetDeviceRequest::Remove {
                code: device.code(),
            }),
    )
    .await
    .expect("the removal waited past its bound on a stuck exec");

    let Err(ployzd_core::machine::LocalMachineError::WorkNotStopped(unstopped)) = removed else {
        panic!("the removal said the exec stopped without knowing: {removed:?}");
    };
    assert_eq!(unstopped.works(), [ployzd_core::machine::Work::Exec]);
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot runs a command Docker fails every look at, so
/// its process is never seen, then its client vanishes and the stop that follows fails. The
/// command stays the Device's: removing the Device says it didn't confirm stopping, and once
/// Docker answers again the next key change stops it.
#[tokio::test(flavor = "multi_thread")]
async fn an_exec_whose_client_vanished_and_whose_stop_failed_stays_reported_until_stopped() {
    let root = TestDir::new("ployzd-exec-vanished");
    let command = ExecCommand::default();
    let stalls = Stalls {
        fail_after_create: true,
        ..Stalls::default()
    };
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Attached, stalls.clone()).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let mut output = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            false,
        )])))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
        ExecResponseFrame::ExecId("slow".into())
    );
    stalls.inspect_failed.notified().await;
    drop(output);
    drop(client);

    let removed = local
        .clone()
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await;
    let Err(ployzd_core::machine::LocalMachineError::WorkNotStopped(unstopped)) = removed else {
        panic!("the removal said the exec stopped without knowing: {removed:?}");
    };
    assert_eq!(unstopped.works(), [ployzd_core::machine::Work::Exec]);
    assert!(command.exited().is_none());

    stalls
        .failing
        .store(false, std::sync::atomic::Ordering::SeqCst);
    local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Approve {
            key: ployz_core::DeviceKey::from(
                ployz_core::authority::Signer::from_seed(&[11; 32]).public(),
            ),
        })
        .await
        .expect("the next key change stopped the exec it still held");
    assert!(command.exited().is_some());
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot runs a command whose output Docker stops
/// sending while it still runs. The command stays the Device's: removing the Device stops it
/// before `device rm` returns.
#[tokio::test(flavor = "multi_thread")]
async fn an_exec_whose_output_ended_while_it_runs_stops_with_its_device() {
    let root = TestDir::new("ployzd-exec-output-ended");
    let command = ExecCommand::default();
    let end = Arc::new(tokio::sync::Notify::new());
    let stalls = Stalls {
        end_output: Some(Arc::clone(&end)),
        ..Stalls::default()
    };
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Attached, stalls.clone()).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let mut output = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            false,
        )])))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
        ExecResponseFrame::ExecId("slow".into())
    );
    end.notify_one();

    local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await
        .unwrap();

    assert!(
        command.exited().is_some(),
        "an exec whose output ended still runs once its Device's removal returned"
    );
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot starts a detached exec, and Docker starts it
/// but the answer is lost. The command is still the Device's: it has stopped by the time
/// removing the Device returns.
#[tokio::test(flavor = "multi_thread")]
async fn an_exec_docker_started_without_answering_stops_with_its_device() {
    let root = TestDir::new("ployzd-exec-lost-start");
    let command = ExecCommand::default();
    let stalls = Stalls {
        lose_start: true,
        ..Stalls::default()
    };
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Detached, stalls).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let started = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            true,
        )])))
        .await;
    assert!(started.is_err(), "a start Docker never answered succeeded");

    local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await
        .unwrap();

    assert!(
        command.exited().is_some(),
        "an exec whose start went unanswered still runs once its Device's removal returned"
    );
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot runs a command Docker has yet to mark running,
/// as Docker answers an attach before it does. The command is the Device's once Docker
/// reports it: removing the Device stops it before `device rm` returns.
#[tokio::test(flavor = "multi_thread")]
async fn an_exec_docker_has_yet_to_mark_running_stops_with_its_device() {
    let root = TestDir::new("ployzd-exec-pending");
    let command = ExecCommand::default();
    let stalls = Stalls::default();
    stalls
        .pending
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Attached, stalls.clone()).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let mut output = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            false,
        )])))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
        ExecResponseFrame::ExecId("slow".into())
    );
    // The server looked twice while Docker reported the command not running, unless it took
    // that for the command's end and told the client so.
    tokio::select! {
        _ = output.message() => {}
        () = inspected(&stalls, 2) => {}
    }
    stalls
        .pending
        .store(false, std::sync::atomic::Ordering::SeqCst);

    local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await
        .unwrap();

    assert!(
        command.exited().is_some(),
        "an exec Docker had yet to mark running still runs once its Device's removal returned"
    );
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot starts a detached exec. Docker loses the
/// start's answer and has yet to mark the command running. The command is the Device's once
/// Docker reports it: removing the Device stops it before `device rm` returns.
#[tokio::test(flavor = "multi_thread")]
async fn an_exec_whose_lost_start_docker_has_yet_to_mark_running_stops_with_its_device() {
    let root = TestDir::new("ployzd-exec-lost-pending");
    let command = ExecCommand::default();
    let stalls = Stalls {
        lose_start: true,
        ..Stalls::default()
    };
    stalls
        .pending
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Detached, stalls.clone()).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let started = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            true,
        )])))
        .await;
    assert!(started.is_err(), "a start Docker never answered succeeded");
    inspected(&stalls, 1).await;
    stalls
        .pending
        .store(false, std::sync::atomic::Ordering::SeqCst);

    local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await
        .unwrap();

    assert!(
        command.exited().is_some(),
        "an exec whose lost start Docker had yet to run still runs once its Device's removal returned"
    );
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot runs a command, and Docker restarts before the
/// server saw its process: it forgets the exec while live-restore keeps the command running.
/// Removing the Device says the exec didn't confirm it stopped, rather than that it did.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_says_when_docker_forgot_an_exec_whose_process_never_showed() {
    let root = TestDir::new("ployzd-exec-forgotten");
    let command = ExecCommand::default();
    let stalls = Stalls {
        forget_after: Some(0),
        ..Stalls::default()
    };
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Attached, stalls).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let mut output = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            false,
        )])))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
        ExecResponseFrame::ExecId("slow".into())
    );

    let removed = local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await;

    let Err(ployzd_core::machine::LocalMachineError::WorkNotStopped(unstopped)) = removed else {
        panic!("the removal said a forgotten exec stopped without knowing: {removed:?}");
    };
    assert_eq!(unstopped.works(), [ployzd_core::machine::Work::Exec]);
    assert!(command.exited().is_none());
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot runs a detached command, and Docker restarts
/// after the server saw its process: it forgets the exec while live-restore keeps the command
/// running. `device rm` never says the exec stopped while its command runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_never_says_a_forgotten_detached_exec_stopped_while_it_runs() {
    let root = TestDir::new("ployzd-exec-forgotten-detached");
    let command = ExecCommand::default();
    let stalls = Stalls {
        forget_after: Some(1),
        ..Stalls::default()
    };
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Detached, stalls.clone()).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let mut output = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            true,
        )])))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
        ExecResponseFrame::ExecId("slow".into())
    );
    // Docker reported the command running before it restarted.
    inspected(&stalls, 1).await;

    let removed = local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await;

    match removed {
        Ok(_) => assert!(
            command.exited().is_some(),
            "the removal said a forgotten exec stopped while its command runs"
        ),
        // The removal came before the server finished taking hold of the process.
        Err(ployzd_core::machine::LocalMachineError::WorkNotStopped(unstopped)) => {
            assert_eq!(unstopped.works(), [ployzd_core::machine::Work::Exec]);
        }
        Err(error) => panic!("{error:?}"),
    }
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot asks for an exec in a Container whose process
/// can't be read, so nothing could tell the command's process from the Container's own. The
/// exec doesn't start, and removing the Device finds nothing to stop.
#[tokio::test(flavor = "multi_thread")]
async fn an_exec_whose_container_cannot_be_read_never_starts() {
    let root = TestDir::new("ployzd-exec-unreadable");
    let command = ExecCommand::default();
    let stalls = Stalls {
        unreadable_init: true,
        ..Stalls::default()
    };
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Attached, stalls).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let started = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            false,
        )])))
        .await;
    assert!(
        started.is_err(),
        "an exec started that nothing could follow"
    );

    local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await
        .expect("the Device left nothing running");
    assert!(!command.started());
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot runs a command Docker can't start, as for a
/// mistyped name. Its client gets Docker's exit code, and removing the Device finds nothing
/// to stop: no process in the Container could be that command.
///
/// The stand-in Container's cgroup is the test runner's, which other processes enter from
/// outside, as an orphan does. One that enters while the exec runs could be the command, so
/// the client then learns that instead of an exit, and the removal stops it once it's gone.
#[tokio::test(flavor = "multi_thread")]
async fn an_exec_docker_could_not_start_leaves_its_removal_nothing_to_stop() {
    let root = TestDir::new("ployzd-exec-unstarted");
    let command = ExecCommand::default();
    let stalls = Stalls {
        start_fails: true,
        ..Stalls::default()
    };
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Attached, stalls).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let mut output = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleeep", "300"],
            false,
        )])))
        .await
        .unwrap()
        .into_inner();
    let mut frames = Vec::new();
    while let Some(payload) = output.message().await.unwrap() {
        frames.push(ExecResponseFrame::decode(&payload).unwrap());
    }
    let exited = match frames.as_slice() {
        [ExecResponseFrame::ExecId(id), ExecResponseFrame::Exit(127)] if id == "slow" => true,
        [ExecResponseFrame::ExecId(id), ExecResponseFrame::Error(_)] if id == "slow" => false,
        unexpected => panic!("{unexpected:?}"),
    };

    let removed = local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await;
    match removed {
        Ok(_) => {}
        Err(ployzd_core::machine::LocalMachineError::WorkNotStopped(unstopped)) if !exited => {
            assert_eq!(unstopped.works(), [ployzd_core::machine::Work::Exec]);
        }
        Err(error) => panic!("an exec Docker never started was left to stop: {error:?}"),
    }
    assert!(!command.started());
    docker_server.abort();
    server.abort();
}

/// A Device whose key also holds Cloud's slot runs a command, and Docker's attach to it fails
/// before the server took hold of its process. Docker then reports the exec not running with
/// exit code 126 while the command runs on. The command is still the Device's: it has
/// stopped by the time removing the Device returns.
#[tokio::test(flavor = "multi_thread")]
async fn an_exec_whose_attach_failed_while_its_command_runs_stops_with_its_device() {
    let root = TestDir::new("ployzd-exec-attach-failed");
    let command = ExecCommand::default();
    let stalls = Stalls {
        attach_fails: true,
        ..Stalls::default()
    };
    let (runtime, container_id, docker_server) =
        stalling_exec_runtime(&root, &command, ExecStart::Attached, stalls.clone()).await;
    let (local, device, address, server) = device_exec_server(&root, runtime).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let mut output = client
        .exec(Request::new(tokio_stream::iter([exec_config(
            &container_id,
            ["sleep", "300"],
            false,
        )])))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        ExecResponseFrame::decode(&output.message().await.unwrap().unwrap()).unwrap(),
        ExecResponseFrame::ExecId("slow".into())
    );
    // The server looked once Docker reported the exit code.
    inspected(&stalls, 1).await;

    local
        .on_local_socket()
        .set_device(ployz_core::SetDeviceRequest::Remove {
            code: device.code(),
        })
        .await
        .unwrap();

    assert!(
        command.exited().is_some(),
        "an exec whose attach failed still runs once its Device's removal returned"
    );
    docker_server.abort();
    server.abort();
}

/// Until the stand-in Docker answered `count` exec inspects in all.
async fn inspected(stalls: &Stalls, count: usize) {
    while stalls.inspects.load(std::sync::atomic::Ordering::SeqCst) < count {
        stalls.inspected.notified().await;
    }
}

/// This Machine's API, over `runtime`, served to a Device whose key also holds Cloud's slot
/// as its own connection would reach it: the Machine, the Device and the address it dials.
async fn device_exec_server(
    root: &TestDir,
    runtime: ContainerRuntime,
) -> (
    ployzd_core::machine::LocalMachine,
    ployz_core::DeviceKey,
    std::net::SocketAddr,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
) {
    device_exec_server_noting(root, runtime, None).await
}

/// [`device_exec_server`], notifying `left` each time the server drops a call it was still
/// handling.
async fn device_exec_server_noting(
    root: &TestDir,
    runtime: ContainerRuntime,
    left: Option<Arc<tokio::sync::Notify>>,
) -> (
    ployzd_core::machine::LocalMachine,
    ployz_core::DeviceKey,
    std::net::SocketAddr,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
) {
    let mut store = ployzd_core::machine::test_support::founder(&root.0.join("machine"), "exec");
    let device = ployzd_core::machine::test_support::device_in_two_slots(&mut store);
    let owner = ployzd_core::machine::RecordOwner::spawn(store).unwrap();
    let local = ployzd_core::machine::LocalMachine::new(owner).with_containers(Some(runtime));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(
        Server::builder()
            .layer(tower::layer::layer_fn(move |inner| NoteLeft {
                inner,
                left: left.clone(),
            }))
            .add_routes(crate::machine_api::device_routes(
                crate::machine_api::MachineService::over(local.clone()),
                device.into(),
            ))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    (local, device, address, server)
}

/// A service that notifies `left` when a call it was handling is dropped unanswered.
#[derive(Clone)]
struct NoteLeft<S> {
    inner: S,
    left: Option<Arc<tokio::sync::Notify>>,
}

impl<S, R> tower::Service<R> for NoteLeft<S>
where
    S: tower::Service<R>,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future =
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<S::Response, S::Error>> + Send>>;

    fn poll_ready(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), S::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: R) -> <Self as tower::Service<R>>::Future {
        struct Unanswered(Option<Arc<tokio::sync::Notify>>);
        impl Unanswered {
            fn answered(mut self) {
                self.0.take();
            }
        }
        impl Drop for Unanswered {
            fn drop(&mut self) {
                if let Some(left) = self.0.take() {
                    left.notify_one();
                }
            }
        }
        let call = self.inner.call(request);
        let unanswered = Unanswered(self.left.clone());
        Box::pin(async move {
            let answered = call.await;
            unanswered.answered();
            answered
        })
    }
}

/// The local process an exec's command runs as. The stand-in Docker starts it when it starts
/// the exec, as a child of this test's process, which stands in for containerd's shim.
#[derive(Clone, Default)]
struct ExecCommand(std::sync::Arc<std::sync::Mutex<Option<Sleep>>>);

impl ExecCommand {
    /// Start the command, as Docker does when it starts the exec.
    fn start(&self) {
        self.0.lock().unwrap().get_or_insert_with(Sleep::spawn);
    }

    /// The command's PID and whether it exited, once Docker started it.
    fn state(&self) -> Option<(u32, Option<std::process::ExitStatus>)> {
        let mut command = self.0.lock().unwrap();
        let command = &mut command.as_mut()?.0;
        Some((command.id(), command.try_wait().unwrap()))
    }

    fn started(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    fn exited(&self) -> Option<std::process::ExitStatus> {
        self.state().expect("Docker started the exec's command").1
    }
}

/// A local `sleep 300`, killed once dropped.
struct Sleep(std::process::Child);

impl Sleep {
    fn spawn() -> Self {
        Self(
            std::process::Command::new("sleep")
                .arg("300")
                .spawn()
                .unwrap(),
        )
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// How the stand-in Docker answers an exec's start.
#[derive(Clone, Copy)]
enum ExecStart {
    Attached,
    /// Attached, writing far more output than the response channel holds, so forwarding
    /// waits on a send.
    Noisy,
    Detached,
}

/// How the stand-in Docker misbehaves, as a test turns it.
#[derive(Clone, Default)]
struct Stalls {
    /// When set, the exec's start reaches the stand-in, which notifies this and answers
    /// only once it holds a permit.
    start: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Semaphore>)>,
    /// When set, the stand-in takes a detached start and closes the connection without
    /// answering, as a start whose answer is lost.
    lose_start: bool,
    /// While set, an exec inspect is never answered.
    inspect: Arc<std::sync::atomic::AtomicBool>,
    /// While set, an exec inspect fails, and each failure notifies `inspect_failed`.
    failing: Arc<std::sync::atomic::AtomicBool>,
    inspect_failed: Arc<tokio::sync::Notify>,
    /// When set, the exec's create sets `failing`.
    fail_after_create: bool,
    /// Exec inspects answered, each notifying `inspected`.
    inspects: Arc<std::sync::atomic::AtomicUsize>,
    inspected: Arc<tokio::sync::Notify>,
    /// While set, an exec inspect reports the command not running with no exit code, as
    /// Docker does before it marks an exec running.
    pending: Arc<std::sync::atomic::AtomicBool>,
    /// When set, the exec inspects Docker answers before it forgets the exec, as it does
    /// when it restarts, and answers each after with 404.
    forget_after: Option<usize>,
    /// When set, Docker reports the Container's process at a PID no process can have, so
    /// its cgroup can't be read.
    unreadable_init: bool,
    /// When set, an attached exec's output ends once this is notified.
    end_output: Option<Arc<tokio::sync::Notify>>,
    /// When set, Docker's attach to an attached exec fails at once, and it reports the exec
    /// not running with exit code 126 and its PID while the command runs on, as moby's
    /// `ContainerExecStart` does.
    attach_fails: bool,
    /// When set, Docker can't start the command, as for a name no file has, and reports the
    /// exec not running with exit code 127 and no process.
    start_fails: bool,
}

/// Above the kernel's largest `pid_max`, so no process has it.
const UNUSABLE_PID: u32 = 4_194_305;

/// A runtime over a stand-in Docker for one exec, `slow`, in a managed Container whose
/// process is a child of this test's, so `command` shares its cgroup and its parent as an
/// exec's process does. Docker reports the exec running with `command`'s PID until it exits.
async fn exec_runtime(
    root: &TestDir,
    command: &ExecCommand,
    start: ExecStart,
) -> (ContainerRuntime, ContainerId, tokio::task::JoinHandle<()>) {
    stalling_exec_runtime(root, command, start, Stalls::default()).await
}

/// [`exec_runtime`] over a stand-in Docker that stalls as `stalls` says.
async fn stalling_exec_runtime(
    root: &TestDir,
    command: &ExecCommand,
    start: ExecStart,
    stalls: Stalls,
) -> (ContainerRuntime, ContainerId, tokio::task::JoinHandle<()>) {
    let docker_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let docker_address = docker_listener.local_addr().unwrap();
    let container_id = ContainerId::parse("b".repeat(64)).unwrap();
    let spec = ployzd_core::docker::test_support::spec_with_sources(vec![]);
    let init = Sleep::spawn();
    let managed = serde_json::json!({
        "Id": container_id.as_str(),
        "State": {"Pid": if stalls.unreadable_init { UNUSABLE_PID } else { init.0.id() }},
        "Config": {"Labels": {
            labels::MANAGED: "",
            labels::NAMESPACE: "app",
            labels::SERVICE_ID: spec.service_id.to_string(),
            labels::SERVICE_NAME: spec.name.to_string(),
        }},
    })
    .to_string();
    let command = command.clone();
    let docker_server = tokio::spawn(async move {
        let _init = init;
        let mut hijacked = Vec::new();
        let mut requests = DockerRequests::new(docker_listener);
        loop {
            let (mut stream, path) = requests.next().await;
            let body = if path.starts_with("/containers/") && path.ends_with("/json") {
                managed.clone()
            } else if path.ends_with("/exec") {
                if stalls.fail_after_create {
                    stalls
                        .failing
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                r#"{"Id":"slow"}"#.to_owned()
            } else if path.starts_with("/exec/slow/start") {
                if !stalls.start_fails {
                    command.start();
                }
                if matches!(start, ExecStart::Detached) && stalls.lose_start {
                    drop(stream);
                    continue;
                }
                if let (ExecStart::Detached, Some((reached, permit))) = (start, &stalls.start) {
                    reached.notify_one();
                    let permit = Arc::clone(permit);
                    tokio::spawn(async move {
                        let _permit = permit.acquire().await.unwrap();
                        let _ = stream
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    });
                    continue;
                }
                match start {
                    ExecStart::Detached => String::new(),
                    ExecStart::Attached | ExecStart::Noisy => {
                        stream
                            .write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n")
                            .await
                            .unwrap();
                        if stalls.attach_fails || stalls.start_fails {
                            drop(stream);
                        } else if matches!(start, ExecStart::Noisy) {
                            tokio::spawn(async move {
                                let mut frame = b"\x01\0\0\0\0\0\x04\0".to_vec();
                                frame.extend([b'x'; 1024]);
                                for _ in 0..4096 {
                                    if stream.write_all(&frame).await.is_err() {
                                        return;
                                    }
                                }
                                std::future::pending::<()>().await;
                            });
                        } else if let Some(end) = &stalls.end_output {
                            let end = Arc::clone(end);
                            tokio::spawn(async move {
                                end.notified().await;
                                drop(stream);
                            });
                        } else {
                            hijacked.push(stream);
                        }
                        continue;
                    }
                }
            } else {
                if stalls.inspect.load(std::sync::atomic::Ordering::SeqCst) {
                    hijacked.push(stream);
                    continue;
                }
                if stalls.failing.load(std::sync::atomic::Ordering::SeqCst) {
                    stream
                        .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                        .await
                        .unwrap();
                    drop(stream);
                    stalls.inspect_failed.notify_one();
                    continue;
                }
                let answered = stalls
                    .inspects
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                stalls.inspected.notify_one();
                if stalls.forget_after.is_some_and(|after| answered >= after) {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 38\r\nConnection: close\r\n\r\n{\"message\":\"No such exec instance: s\"}")
                        .await;
                    continue;
                }
                match command.state() {
                    None if stalls.start_fails => r#"{"Running":false,"ExitCode":127}"#.to_owned(),
                    None => r#"{"Running":false}"#.to_owned(),
                    Some((_, None)) if stalls.pending.load(std::sync::atomic::Ordering::SeqCst) => {
                        r#"{"Running":false}"#.to_owned()
                    }
                    Some((pid, None)) if stalls.attach_fails => format!(
                        r#"{{"Running":false,"ExitCode":126,"Pid":{pid},"ContainerID":"{}"}}"#,
                        "b".repeat(64)
                    ),
                    Some((pid, None)) => format!(
                        r#"{{"Running":true,"Pid":{pid},"ContainerID":"{}"}}"#,
                        "b".repeat(64)
                    ),
                    // Docker names the process once it exited, too.
                    Some((pid, Some(_))) => {
                        format!(r#"{{"Running":false,"ExitCode":143,"Pid":{pid}}}"#)
                    }
                }
            };
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
    });
    let docker = bollard::Docker::connect_with_http(
        &format!("http://{docker_address}"),
        5,
        bollard::API_DEFAULT_VERSION,
    )
    .unwrap();
    let specs = MachineSpecStore::open(root.0.join("machine.db"))
        .await
        .unwrap();
    specs.put(&container_id, None, &spec, None).await.unwrap();
    (
        ContainerRuntime::new(
            LocalDocker::from_client(docker, format!("tcp://{docker_address}")),
            specs,
        ),
        container_id,
        docker_server,
    )
}

/// Requests to the fake Docker. Each connection is read on its own, as Docker serves them
/// at once, so a connection a cancelled call left open with no request holds up none other.
struct DockerRequests {
    listener: tokio::net::TcpListener,
    read: tokio::sync::mpsc::UnboundedSender<(tokio::net::TcpStream, String)>,
    requests: tokio::sync::mpsc::UnboundedReceiver<(tokio::net::TcpStream, String)>,
}

impl DockerRequests {
    fn new(listener: tokio::net::TcpListener) -> Self {
        let (read, requests) = tokio::sync::mpsc::unbounded_channel();
        Self {
            listener,
            read,
            requests,
        }
    }

    /// The next whole request, with its stream and path.
    async fn next(&mut self) -> (tokio::net::TcpStream, String) {
        loop {
            tokio::select! {
                Some(request) = self.requests.recv() => return request,
                accepted = self.listener.accept() => {
                    let (stream, _) = accepted.unwrap();
                    let read = self.read.clone();
                    tokio::spawn(async move {
                        let mut reader = BufReader::new(stream);
                        if let Ok(path) = read_docker_request(&mut reader).await {
                            let _ = read.send((reader.into_inner(), path));
                        }
                    });
                }
            }
        }
    }
}

/// The path of the request `reader` reads whole.
async fn read_docker_request(
    reader: &mut BufReader<tokio::net::TcpStream>,
) -> std::io::Result<String> {
    let mut request = String::new();
    reader.read_line(&mut request).await?;
    let path = request.split_whitespace().nth(1).unwrap_or_default();
    let path = match path.strip_prefix("/v") {
        Some(versioned) => versioned.find('/').map_or(path, |at| &versioned[at..]),
        None => path,
    };
    let path = path.split('?').next().unwrap_or_default().to_owned();
    let mut content_length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap();
        }
    }
    reader.read_exact(&mut vec![0; content_length]).await?;
    Ok(path)
}

async fn accept_docker_request(listener: &tokio::net::TcpListener) -> tokio::net::TcpStream {
    let (stream, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut content_length = 0;
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap();
        }
    }
    reader
        .read_exact(&mut vec![0; content_length])
        .await
        .unwrap();
    reader.into_inner()
}

#[tokio::test]
#[ignore = "requires Docker and alpine:3.23.3"]
async fn l3_015_through_l3_024_exec_and_l3_069_logs_cross_the_real_docker_endpoint() {
    let _lock = DOCKER_NETWORK_LOCK.lock().await;
    let root = TestDir::new("ployzd-docker-observer");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let mut machine_store = ployzd_core::machine::LocalMachineStore::open(&root.0).unwrap();
    machine_store
        .enroll(ployz_core::EnrollRequest {
            role: ployz_core::EnrollAs::Founder {
                initial_policy: Default::default(),
                name: MachineName::parse("stream-test").unwrap(),
                cluster_network: "10.210.0.0/16".parse().unwrap(),
                public_ip: None,
                advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(address)],
                grant: None,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .unwrap();
    let machine = machine_store.record().machine().unwrap().clone();
    let machine_store = ployzd_core::machine::RecordOwner::spawn(machine_store).unwrap();
    let specs = MachineSpecStore::open(root.0.join("machine.db"))
        .await
        .unwrap();
    let docker = LocalDocker::connect().unwrap();
    let runtime = ContainerRuntime::new(docker.clone(), specs);
    let created_network = ensure_ployz_network(&docker.client).await;
    let service_id = ServiceId::random();
    let service_name = ServiceName::parse("stream-api").unwrap();
    let mut spec = fixture_spec(&service_id, &service_name);
    spec.container.command = vec![
        "sh".into(),
        "-c".into(),
        "printf 'container-out\\n'; sleep 0.05; printf 'container-err\\n' >&2; sleep 30".into(),
    ];
    let created = runtime
        .lifecycle()
        .create_for_test(
            &machine.id,
            TEST_GATEWAY,
            ContainerKind::ServiceContainer,
            &Namespace::parse("app").unwrap(),
            &spec,
        )
        .await
        .unwrap();
    runtime
        .lifecycle()
        .start(&created.container_id)
        .await
        .unwrap();

    let api = MachineApi::builder(machine_store.clone())
        .with_local(
            ployzd_core::machine::LocalMachine::new(machine_store)
                .with_containers(Some(runtime.clone())),
        )
        .build();
    let server =
        tokio::spawn(Server::builder().serve_with_incoming(api, TcpListenerStream::new(listener)));
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap();

    let frames = exec_frames(
        &mut client,
        &created.container_id,
        ["sh", "-c", "printf out; printf err >&2; exit 42"],
        false,
    )
    .await
    .unwrap();
    assert!(frames.contains(&ExecResponseFrame::Stdout(b"out".to_vec())));
    assert!(frames.contains(&ExecResponseFrame::Stderr(b"err".to_vec())));
    assert!(matches!(frames.last(), Some(ExecResponseFrame::Exit(42))));

    let channel = tonic::transport::Endpoint::from_shared(format!("http://{address}"))
        .unwrap()
        .initial_stream_window_size(1024)
        .initial_connection_window_size(1024)
        .connect()
        .await
        .unwrap();
    let mut slow_client = MachineRpcClient::new(channel);
    let config = exec_config(
        &created.container_id,
        ["sh", "-c", "head -c 8388608 /dev/zero"],
        false,
    );
    let mut output = slow_client
        .exec(Request::new(tokio_stream::iter([config])))
        .await
        .unwrap()
        .into_inner();
    let mut bytes = 0;
    let mut exit = None;
    while let Some(frame) = output.message().await.unwrap() {
        match ExecResponseFrame::decode(&frame).unwrap() {
            ExecResponseFrame::ExecId(_) => {}
            ExecResponseFrame::Stdout(output) => {
                assert!(output.iter().all(|byte| *byte == 0));
                bytes += output.len();
                // real-wait: a slow reader makes real Docker exec output back up behind flow control.
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            ExecResponseFrame::Exit(code) => exit = Some(code),
            other @ (ExecResponseFrame::Stderr(_) | ExecResponseFrame::Error(_)) => {
                panic!("unexpected exec frame: {other:?}")
            }
        }
    }
    assert_eq!(bytes, 8_388_608);
    assert_eq!(exit, Some(0));

    let open_config = exec_config(
        &created.container_id,
        ["sh", "-c", "sleep 30 & exit 7"],
        false,
    );
    let (request_sender, request_receiver) = tokio::sync::mpsc::channel(1);
    request_sender.send(open_config).await.unwrap();
    let request = Request::new(ReceiverStream::new(request_receiver));
    let mut output = client.exec(request).await.unwrap().into_inner();
    let open_frames = tokio::time::timeout(Duration::from_secs(5), async {
        let mut frames = Vec::new();
        while let Some(frame) = output.message().await? {
            frames.push(ExecResponseFrame::decode(&frame).unwrap());
        }
        Ok::<_, Status>(frames)
    })
    .await
    .expect("exec output must close while the request stream remains open")
    .unwrap();
    assert!(matches!(
        open_frames.last(),
        Some(ExecResponseFrame::Exit(7))
    ));
    drop(request_sender);

    let detached = exec_frames(
        &mut client,
        &created.container_id,
        ["sh", "-c", "sleep 1"],
        true,
    )
    .await
    .unwrap();
    assert!(matches!(
        detached.as_slice(),
        [ExecResponseFrame::ExecId(_)]
    ));

    let empty = ExecRequestFrame::Config(ExecConfig {
        container_id: created.container_id,
        options: ExecOptions {
            command: vec![],
            attach_stdin: false,
            attach_stdout: true,
            attach_stderr: true,
            tty: false,
            detach: false,
        },
    })
    .encode()
    .unwrap();
    let request = Request::new(tokio_stream::iter([empty]));
    assert_eq!(
        client.exec(request).await.unwrap_err().code(),
        tonic::Code::InvalidArgument
    );

    let logs = op::TailLogs::into_request(TailLogsRequest {
        target: LiveLogTarget::Container(created.container_id),
        options: LogsOptions {
            follow: false,
            tail: -1,
            since_nanos: None,
            until_unix_seconds: None,
        },
    })
    .encode()
    .unwrap();
    let request = Request::new(logs);
    let entries = client
        .tail_logs(request)
        .await
        .unwrap()
        .into_inner()
        .map(|entry| LogEntry::decode(&entry.unwrap()).unwrap())
        .collect::<Vec<_>>()
        .await;
    assert_eq!(
        entries
            .iter()
            .filter(|entry| matches!(entry.body, LogBody::Stdout(_) | LogBody::Stderr(_)))
            .map(|entry| entry.body.clone())
            .collect::<Vec<_>>(),
        [
            LogBody::Stdout(b"container-out\n".to_vec()),
            LogBody::Stderr(b"container-err\n".to_vec()),
        ]
    );

    runtime
        .lifecycle()
        .remove(
            &created.container_id,
            ployzd_core::docker::VolumeDisposal::Keep,
            true,
        )
        .await
        .unwrap();
    server.abort();
    cleanup_ployz_network(&docker.client, created_network).await;
}

async fn exec_frames<const N: usize>(
    client: &mut MachineRpcClient<tonic::transport::Channel>,
    container_id: &ContainerId,
    command: [&str; N],
    detach: bool,
) -> Result<Vec<ExecResponseFrame>, Status> {
    let config = exec_config(container_id, command, detach);
    let request = Request::new(tokio_stream::iter([config]));
    let mut stream = client.exec(request).await?.into_inner();
    let mut frames = Vec::new();
    while let Some(frame) = stream.message().await? {
        frames.push(ExecResponseFrame::decode(&frame).unwrap());
    }
    Ok(frames)
}

fn exec_config<const N: usize>(
    container_id: &ContainerId,
    command: [&str; N],
    detach: bool,
) -> OpaquePayload {
    ExecRequestFrame::Config(ExecConfig {
        container_id: *container_id,
        options: ExecOptions {
            command: command.into_iter().map(ToOwned::to_owned).collect(),
            attach_stdin: !detach,
            attach_stdout: !detach,
            attach_stderr: !detach,
            tty: false,
            detach,
        },
    })
    .encode()
    .unwrap()
}
