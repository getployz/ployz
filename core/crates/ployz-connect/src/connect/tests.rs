use std::sync::Arc;

use crate::cluster::Call;
use crate::connect::{
    connect_demanding, connect_selected_expecting, connect_selected_in_order,
    connect_selected_with, test_support,
};
use ployz_core::error_chain;
use std::{fs, os::unix::fs::symlink, process::Command as StdCommand, time::Duration};

use super::*;
use crate::context::SshDestination;
use ployz_core::Rpc;
use tokio::io::AsyncWriteExt;

#[test]
fn setup_retry_classifies_ssh_and_preserves_aggregate_cause() {
    use std::os::unix::process::ExitStatusExt;
    for (detail, retry, aggregate) in [
        ("Connection timed out", Retry::Now, Retry::AfterRestart),
        ("Connection refused", Retry::Now, Retry::AfterRestart),
        ("Permission denied (publickey)", Retry::Never, Retry::Never),
        ("Host key verification failed", Retry::Never, Retry::Never),
        (
            "user@jump: Permission denied (publickey).\nConnection closed by UNKNOWN port 65535",
            Retry::Never,
            Retry::Never,
        ),
    ] {
        let ssh_error = ConnectError::SshProbe {
            target: crate::shown::Shown::placeholder("host"),
            status: std::process::ExitStatus::from_raw(255 << 8),
            failure: SshFailure::of(detail),
        };
        assert_eq!(ssh_error.retry(), retry);
        let error = ConnectError::AllFailed {
            relayed: false,
            selection: ConnectionSource::Direct,
            attempts: 1,
            server: None,
            retry: aggregate,
            reached: false,
            last: Some(Box::new(ssh_error)),
        };
        assert_eq!(error.retry(), aggregate);
        let text = error_chain::row(&error);
        assert!(!text.contains("user@jump"), "{text}");
        assert_eq!(
            text.contains("ssh-add"),
            detail.contains("Permission denied"),
            "{detail}"
        );
    }
}

#[tokio::test]
async fn setup_retry_preserves_transient_failures_in_either_connection_order() {
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ssh");
    for (hosts, retryable) in [
        (["user@transient", "user@permanent"], true),
        (["user@permanent", "user@transient"], true),
        (["user@permanent", "user@permanent"], false),
    ] {
        let selected = SelectedConnections {
            source: ConnectionSource::Context("prod".into()),
            connections: hosts
                .into_iter()
                .map(|host| Connection::ssh(SshDestination::parse(host).unwrap()))
                .collect(),
        };
        let error =
            match connect_selected_with(selected, Arc::new(SystemConnector::new(program))).await {
                Err(error) => error,
                Ok(_) => panic!("script must reject every connection"),
            };
        assert_eq!(error.retry() != Retry::Never, retryable, "{error}");
        if !retryable {
            assert!(
                error_chain::row(&error).contains("unlock your key with ssh-add"),
                "{error}"
            );
        }
    }
}

#[tokio::test]
async fn target_timeout_becomes_a_typed_partial_failure() {
    let error = apply_timeout(
        Some(Duration::from_millis(1)),
        std::future::pending::<Result<(), ConnectError>>(),
    )
    .await
    .map_err(rpc_error)
    .unwrap_err();

    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(error.message, "target Machine RPC timed out");
}

/// ssh takes an IPv6 host bare and its port from `-p`; scp still needs the brackets (#3437).
#[test]
fn a_bracketed_ipv6_destination_reaches_ssh_without_its_brackets() {
    for (written, port) in [
        ("root@[2001:db8::1]:2222", Some(2222)),
        ("root@[2001:db8::1]", None),
        ("root@2001:db8::1", None),
    ] {
        let destination = SshDestination::parse(written).unwrap();
        assert_eq!(destination.target(), "root@2001:db8::1", "{written}");
        assert_eq!(destination.copy_target(), "root@[2001:db8::1]", "{written}");
        assert_eq!(destination.port(), port, "{written}");
        assert_eq!(destination.as_str(), written, "{written}");
    }
    for refused in [
        "root@[2001:db8::1]:0",
        "root@[example.com]:22",
        "root@[2001:db8::1]x",
    ] {
        assert!(SshDestination::parse(refused).is_err(), "{refused}");
    }
}

#[test]
fn system_ssh_command_uses_noninteractive_authentication() {
    let destination = SshDestination::parse("deploy@example.com:2222").unwrap();

    let args = ssh_args(
        &destination,
        Some(Path::new("/keys/deploy")),
        None,
        SshMaster::Share,
        SystemConnector::default().ssh_timeout,
    );

    assert_eq!(
        args,
        [
            "-o",
            "ConnectTimeout=20",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-T",
            "-p",
            "2222",
            "-i",
            "/keys/deploy",
            "deploy@example.com",
            "ployzd",
            "dial-stdio",
        ]
    );
    assert!(!args.iter().any(|arg| arg.contains("id_*")));
    assert!(args.contains(&"BatchMode=yes".to_owned()));
}

#[test]
fn transport_predicates_follow_the_grpc_code() {
    #[rustfmt::skip]
    let cases = [
        (tonic::Code::Ok,                 false, false, false, RpcErrorCode::Internal),
        (tonic::Code::Cancelled,          false, false, false, RpcErrorCode::Internal),
        (tonic::Code::Unknown,            false, false, false, RpcErrorCode::Internal),
        (tonic::Code::InvalidArgument,    false, false, false, RpcErrorCode::InvalidArgument),
        (tonic::Code::DeadlineExceeded,   true,  false, false, RpcErrorCode::Unavailable),
        (tonic::Code::NotFound,           false, false, true,  RpcErrorCode::NotFound),
        (tonic::Code::AlreadyExists,      false, false, false, RpcErrorCode::Conflict),
        (tonic::Code::PermissionDenied,   false, false, false, RpcErrorCode::from("forbidden")),
        (tonic::Code::ResourceExhausted,  false, false, false, RpcErrorCode::Internal),
        (tonic::Code::FailedPrecondition, false, false, false, RpcErrorCode::Internal),
        (tonic::Code::Aborted,            false, false, false, RpcErrorCode::Conflict),
        (tonic::Code::OutOfRange,         false, false, false, RpcErrorCode::Internal),
        (tonic::Code::Unimplemented,      false, false, false, RpcErrorCode::Unsupported),
        (tonic::Code::Internal,           false, false, false, RpcErrorCode::Internal),
        (tonic::Code::Unavailable,        true,  true,  false, RpcErrorCode::Unavailable),
        (tonic::Code::DataLoss,           false, false, false, RpcErrorCode::Internal),
        (tonic::Code::Unauthenticated,    false, false, false, RpcErrorCode::Unauthenticated),
    ];

    for (code, retryable, unavailable, not_found, rpc) in cases {
        let error = TransportError::from(tonic::Status::new(code, "x"));
        assert_eq!(
            error.to_rpc_error().code.retry() == Retry::Now,
            retryable,
            "{code:?}"
        );
        assert_eq!(error.is_unavailable(), unavailable, "{code:?}");
        assert_eq!(error.is_not_found(), not_found, "{code:?}");
        assert_eq!(error.to_rpc_error().code, rpc, "{code:?}");
    }
}

#[test]
fn machine_rpc_status_prints_the_message_not_transport_metadata() {
    let status = tonic::Status::invalid_argument("invalid log time \"notatime\"");
    let leaked = status.to_string();
    assert!(leaked.contains("MetadataMap"), "{leaked}");
    assert!(leaked.contains("InvalidArgument"), "{leaked}");

    let error = TransportError::from(status);
    assert_eq!(error.to_string(), "invalid log time \"notatime\"");
    assert_eq!(
        error_chain::row(&ConnectError::Rpc(error)),
        "Ployz's call to your Server's daemon failed: invalid log time \"notatime\""
    );
}

#[test]
fn a_daemon_status_carries_its_causes_to_cause_lines() {
    let sent =
        RpcError::unavailable("transport error").with_causes(vec!["keep-alive timed out".into()]);
    let status = ployz_core::caused_status(tonic::Code::Unavailable, &sent);
    let error = TransportError::from(status);
    assert_eq!(error.to_string(), "transport error");
    assert_eq!(error_chain::causes(&error), ["keep-alive timed out"]);
    let rpc = error.to_rpc_error();
    assert_eq!(rpc.cause, ["keep-alive timed out"]);
    assert_eq!(rpc.details, Value::Null);
}

#[test]
fn reached_target_cleanup_rejections_are_not_unreachable_fallbacks() {
    assert!(
        ConnectError::Rpc(TransportError::from(tonic::Status::unavailable(
            "route failed"
        )))
        .is_unreachable()
    );
    assert!(
        !ConnectError::Rpc(TransportError::from(tonic::Status::unimplemented(
            "older daemon"
        )))
        .is_unreachable()
    );
    assert!(!ConnectError::Remote(RpcError::unavailable("Docker is unavailable")).is_unreachable());
}

#[test]
fn setup_retry_waits_for_an_answer_but_not_past_one() {
    let dropped = io::Error::new(io::ErrorKind::BrokenPipe, "connection closed");
    for (status, retry) in [
        // The client made this status: the daemon never answered.
        (
            tonic::Status::from_error(Box::new(dropped)),
            Retry::AfterRestart,
        ),
        // The daemon answered with this status.
        (
            tonic::Status::unknown("upgrade record is unreadable"),
            Retry::Never,
        ),
    ] {
        let error = ConnectError::from(status);
        assert_eq!(error.retry(), retry, "{error}");
    }
}

#[test]
fn each_connect_failure_names_one_retry_class() {
    let remote = |code| ConnectError::Remote(RpcError::new(code, "x"));
    for (error, retry) in [
        (
            ConnectError::Io(io::ErrorKind::ConnectionRefused.into()),
            Retry::Now,
        ),
        (
            ConnectError::Io(io::Error::from_raw_os_error(11)),
            Retry::Now,
        ),
        (
            ConnectError::Io(io::ErrorKind::PermissionDenied.into()),
            Retry::Never,
        ),
        (
            ConnectError::from(tonic::Status::unavailable("x")),
            Retry::Now,
        ),
        (
            ConnectError::from(tonic::Status::cancelled("x")),
            Retry::AfterRestart,
        ),
        (
            ConnectError::from(tonic::Status::not_found("x")),
            Retry::Never,
        ),
        (ConnectError::EntryNotReady, Retry::AfterRestart),
        (ConnectError::ListedUnanswered, Retry::AfterRestart),
        (remote(RpcErrorCode::Unavailable), Retry::Never),
        (ConnectError::ClientRefused, Retry::Never),
        (ConnectError::OlderMachine, Retry::Never),
        (ConnectError::SshClientMissing, Retry::Never),
    ] {
        assert_eq!(error.retry(), retry, "{error}");
    }
}

#[test]
fn deadline_exceeded_is_retryable_not_unreachable() {
    let error = ConnectError::Rpc(TransportError::from(tonic::Status::deadline_exceeded(
        "timed out",
    )));
    assert_eq!(error.retry(), Retry::Now);
    assert!(!error.is_unreachable());
}

/// What a direct call observed, as the client's own error says it and as a caller reads it
/// back: who answered, whether the call went out, and whether a dial failed first.
#[test]
fn a_direct_call_tells_each_outcome_apart() {
    #[derive(Debug, PartialEq)]
    struct Seen {
        unanswered: bool,
        target_unreached: bool,
        replied: bool,
        timed_out: bool,
        undialed: bool,
        never_reached: bool,
    }
    let seen = |error: ConnectError| {
        let replied = error.target_replied();
        let call = crate::connect::CallError::from(error);
        Seen {
            unanswered: call.unanswered,
            target_unreached: call.target_unreached,
            replied,
            timed_out: call.error.timed_out(),
            undialed: call.error.undialed(),
            never_reached: call.error.never_reached(),
        }
    };
    let none = Seen {
        unanswered: false,
        target_unreached: false,
        replied: false,
        timed_out: false,
        undialed: false,
        never_reached: false,
    };
    // A status that carries an old router's mark is the target's own reply now.
    let mut marked = tonic::Status::with_details(
        tonic::Code::Unavailable,
        "Machine did not answer",
        bytes::Bytes::from_static(br#"{"reason":"target_unanswered"}"#),
    );
    for key in ["ployz-target-unanswered", "ployz-target-unreached"] {
        marked
            .metadata_mut()
            .insert(key, tonic::metadata::MetadataValue::from_static("1"));
    }
    let lost = tonic::Status::from_error(Box::new(io::Error::new(
        io::ErrorKind::BrokenPipe,
        "connection closed",
    )));
    for (name, error, expected) in [
        (
            "reply",
            ConnectError::from(tonic::Status::unavailable("Cluster is not available")),
            Seen {
                replied: true,
                ..none
            },
        ),
        (
            "refusal",
            ConnectError::from(tonic::Status::permission_denied("not for Operators")),
            Seen {
                replied: true,
                ..none
            },
        ),
        (
            "marked reply",
            ConnectError::from(marked),
            Seen {
                replied: true,
                ..none
            },
        ),
        (
            "lost reply",
            ConnectError::from(lost),
            Seen {
                unanswered: true,
                ..none
            },
        ),
        (
            "failed dial",
            ConnectError::Io(io::Error::new(io::ErrorKind::ConnectionRefused, "refused")),
            Seen {
                target_unreached: true,
                undialed: true,
                never_reached: true,
                ..none
            },
        ),
        (
            "timed out",
            ConnectError::Rpc(TransportError::budget_expired(
                "target Machine RPC timed out",
            )),
            Seen {
                unanswered: true,
                timed_out: true,
                ..none
            },
        ),
        (
            "missing route",
            ConnectError::NoRoute { target: None },
            Seen {
                unanswered: true,
                never_reached: true,
                ..none
            },
        ),
        (
            "connection attempt",
            ConnectError::Attempt("management stream: closed".into()),
            Seen {
                unanswered: true,
                ..none
            },
        ),
    ] {
        assert_eq!(seen(error), expected, "{name}");
    }
}

/// A setup wait that runs out may have sent on an earlier attempt, so it never says the
/// target missed the call. When the target answered last, its answer stands.
#[test]
fn a_spent_setup_wait_is_never_an_undialed_target() {
    let spent = |last: Option<ConnectError>, in_flight| {
        crate::transport::rpc_error(ConnectError::Exhausted(Box::new(
            crate::setup_retry::Error::Exhausted {
                operation: "Could not reach Server machine-2".into(),
                wait: std::time::Duration::from_secs(60),
                last,
                in_flight,
            },
        )))
    };
    let dial = || ConnectError::Io(io::Error::new(io::ErrorKind::ConnectionRefused, "refused"));
    for error in [spent(Some(dial()), false), spent(None, false)] {
        assert!(error.target_unanswered(), "{error:?}");
        assert!(!error.undialed() && !error.never_reached(), "{error:?}");
    }
    let docker = || ConnectError::Remote(RpcError::docker_down());
    let answered = spent(Some(docker()), false);
    assert!(answered.is_docker_down(), "{answered:?}");
    assert!(!answered.target_unanswered(), "{answered:?}");
    let pending = spent(Some(docker()), true);
    assert!(
        pending.target_unanswered() && !pending.undialed(),
        "{pending:?}"
    );
}

#[test]
fn only_a_spent_budget_reports_the_target_unanswered() {
    let dropped = io::Error::new(io::ErrorKind::BrokenPipe, "connection closed");
    for (error, unanswered) in [
        (
            ConnectError::Rpc(TransportError::budget_expired(
                "target Machine RPC timed out",
            )),
            true,
        ),
        // A daemon sent these: something answered.
        (
            ConnectError::from(tonic::Status::deadline_exceeded("timed out")),
            false,
        ),
        (
            ConnectError::from(tonic::Status::unavailable("Machine is not participating")),
            false,
        ),
        // The client made this status: the connection dropped, not the target.
        (
            ConnectError::from(tonic::Status::from_error(Box::new(dropped))),
            false,
        ),
        (
            ConnectError::Io(io::Error::new(io::ErrorKind::ConnectionRefused, "refused")),
            false,
        ),
        (ConnectError::EntryNotReady, false),
        (ConnectError::ListedUnanswered, false),
    ] {
        assert_eq!(error.target_unanswered(), unanswered, "{error}");
    }
}

#[test]
fn only_a_call_that_got_no_status_back_is_unreplied() {
    let dropped = io::Error::new(io::ErrorKind::BrokenPipe, "connection closed");
    for (error, unreplied) in [
        (
            ConnectError::Rpc(TransportError::budget_expired(
                "target Machine RPC timed out",
            )),
            true,
        ),
        (
            ConnectError::from(tonic::Status::from_error(Box::new(dropped))),
            true,
        ),
        // A daemon sent these, so it refused before acting.
        (
            ConnectError::from(tonic::Status::unavailable("Cluster is not available")),
            false,
        ),
        (
            ConnectError::Remote(RpcError::unavailable("Cluster store is not available")),
            false,
        ),
    ] {
        assert_eq!(error.unreplied(), unreplied, "{error}");
    }
}

async fn poll_os<T>(mut ready: impl FnMut() -> Option<T>) -> T {
    loop {
        if let Some(value) = ready() {
            return value;
        }
        // real-wait: polls the OS for a fake SSH child's pid file or a process's exit; neither emits an event a test can await
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn exited(pid: u32) {
    poll_os(|| {
        let alive = StdCommand::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        (!alive).then_some(())
    })
    .await;
}

#[tokio::test]
async fn cancelling_ssh_establishment_returns_without_waiting_for_ssh() {
    let root = std::env::temp_dir().join(format!("ployz-ssh-cancel-{}", std::process::id()));
    let program = root.join("ssh");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ssh"),
        &program,
    )
    .unwrap();
    let connector = SystemConnector::new(&program);
    let connection = Connection::ssh(SshDestination::parse("user@cancel").unwrap());

    let pid = tokio::time::timeout(Duration::from_secs(5), async {
        // Finishing the readiness branch drops the pending connection and its SSH child.
        tokio::select! {
            result = connector.connect(&connection) => panic!("SSH finished before cancellation: {result:?}"),
            pid = poll_os(|| {
                fs::read_to_string(program.with_extension("pid"))
                    .ok()
                    .and_then(|contents| contents.trim().parse::<u32>().ok())
            }) => pid,
        }
    })
    .await
    .expect("fake SSH did not publish its PID");
    tokio::time::timeout(Duration::from_secs(1), exited(pid))
        .await
        .expect("ssh was not killed");

    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn an_ssh_dial_beside_another_starts_no_master_to_outlive_it() {
    let root = tempfile::tempdir().unwrap();
    let program = root.path().join("ssh");
    symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ssh"),
        &program,
    )
    .unwrap();
    let connector = SystemConnector::new(&program);
    let connection = Connection::ssh(SshDestination::parse("user@record").unwrap());
    // Without a control directory no dial multiplexes, so none starts a master.
    let multiplexed = control_path().is_some();
    for beside in [false, true] {
        let _ = fs::remove_file(program.with_extension("args"));
        // The session child is held open until the channel drops, so it has
        // time to record its arguments.
        let _channel = if beside {
            connector.connect_beside(&connection).await
        } else {
            connector.connect(&connection).await
        };
        let invocations = tokio::time::timeout(
            Duration::from_secs(5),
            poll_os(|| {
                let recorded = fs::read_to_string(program.with_extension("args")).unwrap();
                (recorded.lines().count() == 2).then_some(recorded)
            }),
        )
        .await
        .expect("the probe and the session both ran");
        for invocation in invocations.lines() {
            assert_eq!(
                invocation.contains("ControlMaster=auto"),
                multiplexed && !beside,
                "{invocation}"
            );
            assert_eq!(
                invocation.contains("ControlMaster=no"),
                multiplexed && beside,
                "{invocation}"
            );
        }
    }
}

#[tokio::test]
async fn missing_ssh_program_names_the_local_client() {
    let connector = SystemConnector::new("/ployz-missing-ssh-client");
    let connection = Connection::ssh(SshDestination::parse("user@example.com").unwrap());
    let message = connector
        .connect(&connection)
        .await
        .expect_err("missing ssh program must fail");
    assert!(
        matches!(message, ConnectError::SshClientMissing),
        "{message:?}"
    );
    assert_eq!(
        message.to_string(),
        "local ssh client not found; install an ssh client"
    );
    assert!(!message.to_string().contains("os error"), "{message}");
}

#[tokio::test]
async fn missing_ssh_client_survives_connection_selection() {
    let error = match connect_selected_with(
        SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![Connection::ssh(
                SshDestination::parse("user@example.com").unwrap(),
            )],
        },
        Arc::new(SystemConnector::new("/ployz-missing-ssh-client")),
    )
    .await
    {
        Err(error) => error,
        Ok(_) => panic!("missing ssh program must fail"),
    };
    assert!(matches!(error, ConnectError::SshClientMissing), "{error:?}");
    assert_eq!(
        error.to_string(),
        "local ssh client not found; install an ssh client"
    );
    assert!(!error.to_string().contains("os error"), "{error}");
}

#[tokio::test]
async fn missing_ssh_client_does_not_skip_later_non_ssh_connections() {
    let error = connect_selected_with(
        SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![
                Connection::ssh(SshDestination::parse("user@example.com").unwrap()),
                Connection::unix("/ployz-missing-rpc.sock").unwrap(),
            ],
        },
        Arc::new(SystemConnector::new("/ployz-missing-ssh-client")),
    )
    .await
    .err()
    .expect("both unavailable connections must fail");
    assert!(
        matches!(error, ConnectError::AllFailed { attempts: 2, .. }),
        "{error:?}"
    );
}

/// A daemon on `socket` that refuses discovery with `status`.
async fn refusing_daemon(socket: &std::path::Path, status: fn() -> tonic::Status) {
    use ployz_core::{MachineRpcServer, OpaquePayload};
    use ployz_testkit::fake_machine::{Fake, FakeMachine};

    struct Daemon(fn() -> tonic::Status);

    #[tonic::async_trait]
    impl FakeMachine for Daemon {
        async fn describe_contract(
            &self,
            _request: tonic::Request<OpaquePayload>,
        ) -> Result<tonic::Response<OpaquePayload>, tonic::Status> {
            Err((self.0)())
        }
    }

    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(MachineRpcServer::new(Fake(Daemon(status))))
            .serve_with_incoming(tokio_stream::wrappers::UnixListenerStream::new(listener)),
    );
}

#[tokio::test]
async fn missing_ssh_client_keeps_an_earlier_daemons_answer() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("refusing.sock");
    refusing_daemon(&socket, || tonic::Status::unauthenticated("not authorized")).await;
    let error = connect_selected_with(
        SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![
                Connection::unix(&socket).unwrap(),
                Connection::ssh(SshDestination::parse("user@example.com").unwrap()),
            ],
        },
        Arc::new(SystemConnector::new("/ployz-missing-ssh-client")),
    )
    .await
    .err()
    .expect("a refusal and a missing ssh client must fail");
    assert!(
        matches!(
            error,
            ConnectError::AllFailed {
                attempts: 2,
                reached: true,
                ..
            }
        ),
        "{error:?}"
    );
    assert!(!error.unreached(), "{error:?}");
}

#[tokio::test]
async fn several_refusing_daemons_name_the_server_tried_last() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = ["first.sock", "second.sock"].map(|name| dir.path().join(name));
    for socket in &sockets {
        refusing_daemon(socket, || tonic::Status::unauthenticated("not authorized")).await;
    }
    let ids = ["a", "b"].map(|digit| MachineId::parse(digit.repeat(32)).unwrap());
    let [_, last] = ids;
    let refused = |names: [Option<&'static str>; 2]| {
        let connections = sockets
            .iter()
            .zip(ids)
            .zip(names)
            .map(|((socket, id), name)| {
                let connection = Connection::unix(socket).unwrap().with_machine_id(id);
                match name {
                    Some(name) => connection.with_name(name),
                    None => connection,
                }
            })
            .collect();
        async move {
            connect_selected_with(
                SelectedConnections {
                    source: ConnectionSource::Cloud,
                    connections,
                },
                Arc::new(SystemConnector::default()),
            )
            .await
            .err()
            .expect("every daemon refuses")
            .to_string()
        }
    };

    assert_eq!(
        refused([Some("web-1"), Some("web-2")]).await,
        "A Server's daemon answered, but the 2 connections from Cloud all failed. \
         Server web-2, tried last, refused the connection."
    );
    // Cloud never learned their names: the Machine ID says which.
    assert_eq!(
        refused([None, None]).await,
        format!(
            "A Server's daemon answered, but the 2 connections from Cloud all failed. \
             Server {}, tried last, refused the connection.",
            last
        )
    );
    // A connection that says no Server, as `--connect` gives, names none.
    let error = connect_selected_with(
        SelectedConnections {
            source: ConnectionSource::Direct,
            connections: sockets
                .iter()
                .map(|socket| Connection::unix(socket).unwrap())
                .collect(),
        },
        Arc::new(SystemConnector::default()),
    )
    .await
    .err()
    .expect("every daemon refuses");
    assert_eq!(
        error.to_string(),
        "A Server's daemon answered, but the 2 connections from the given connection all failed."
    );
}

#[tokio::test]
async fn a_cancelled_status_a_daemon_sent_is_an_answer() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("cancelling.sock");
    refusing_daemon(&socket, || tonic::Status::cancelled("shutting down")).await;
    let error = connect_selected_with(
        SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![Connection::unix(&socket).unwrap()],
        },
        Arc::new(SystemConnector::new("/ployz-missing-ssh-client")),
    )
    .await
    .err()
    .expect("a cancelled discovery must fail");
    assert!(!error.unreached(), "{error:?}");
    assert_eq!(error.retry(), Retry::AfterRestart, "{error:?}");
    let mut local = tonic::Status::cancelled("connection closed");
    local.set_source(Arc::new(io::Error::new(
        io::ErrorKind::BrokenPipe,
        "connection closed",
    )));
    assert!(ConnectError::Rpc(TransportError::from(local)).unreached());
}

#[tokio::test]
async fn stalled_ssh_probe_obeys_configured_timeout() {
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ssh");
    let connector = SystemConnector::new(program).with_ssh_timeout(Duration::from_millis(100));
    let connection = Connection::ssh(SshDestination::parse("user@timeout").unwrap());
    let result = tokio::time::timeout(Duration::from_secs(2), connector.connect(&connection))
        .await
        .expect("SSH setup must stop at its own deadline");
    assert!(
        matches!(result, Err(ConnectError::Io(ref error)) if error.kind() == io::ErrorKind::TimedOut),
        "{result:?}"
    );
}

#[tokio::test]
async fn child_stream_preserves_half_close_and_reaps_on_cancellation() {
    use tokio::io::AsyncReadExt;
    let mut stream = spawn_child(
        Path::new("sh"),
        &["-c".into(), "cat; printf response-after-eof".into()],
    )
    .unwrap();
    stream.write_all(b"request").await.unwrap();
    stream.shutdown().await.unwrap();
    let mut result = String::new();
    tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut result))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result, "requestresponse-after-eof");
    assert!(stream.child().wait().await.unwrap().success());

    let mut child = spawn_child(Path::new("cat"), &[]).unwrap();
    let pid = child.child().id().unwrap();
    drop(child);
    tokio::time::timeout(Duration::from_secs(3), exited(pid))
        .await
        .expect("cancelled helper was not reaped");
}

#[tokio::test(start_paused = true)]
async fn local_socket_that_accepts_but_never_serves_fails_as_starting() {
    // systemd's ployz.socket queues connects while ployz.service is still starting.
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ployz.sock");
    let _backlog = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let selected = SelectedConnections {
        source: ConnectionSource::Direct,
        connections: vec![Connection::unix(&path).unwrap()],
    };
    // Paused time: the confirm timeout elapses virtually. No outer guard, since
    // auto-advance would jump to it while the socket I/O is in flight.
    let error = match connect_selected_with(selected, Arc::new(SystemConnector::default())).await {
        Err(error) => error,
        Ok(_) => panic!("a daemon that never serves must not be confirmed"),
    };
    assert!(
        error_chain::row(&error).contains("may still be starting"),
        "{error}"
    );
    assert_eq!(error.retry(), Retry::AfterRestart, "{error}");
}

enum Scripted {
    Confirms,
    ConfirmsAfter(Box<dyn Fn() -> tokio::time::Sleep + Send + Sync>),
    Silent,
    Fails,
}

#[derive(Debug, PartialEq, Eq)]
struct Dialled {
    index: usize,
    at: Duration,
    beside: bool,
}

/// Dials each entry as its script says, recording every dial and every dial
/// dropped before it finished.
struct ScriptedConnector {
    entries: Vec<(Connection, Scripted)>,
    epoch: tokio::time::Instant,
    dials: std::sync::Mutex<Vec<Dialled>>,
    abandoned: std::sync::Mutex<Vec<usize>>,
}

struct Unfinished<'a>(&'a std::sync::Mutex<Vec<usize>>, usize);

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().push(self.1);
    }
}

impl ScriptedConnector {
    fn new(entries: Vec<(Connection, Scripted)>) -> Arc<Self> {
        Arc::new(Self {
            entries,
            epoch: tokio::time::Instant::now(),
            dials: Default::default(),
            abandoned: Default::default(),
        })
    }

    fn selected(&self) -> SelectedConnections {
        SelectedConnections {
            source: ConnectionSource::Cloud,
            connections: self
                .entries
                .iter()
                .map(|(entry, _)| entry.clone())
                .collect(),
        }
    }

    async fn dial(&self, connection: &Connection, beside: bool) -> Result<Channel, ConnectError> {
        let (index, (_, script)) = self
            .entries
            .iter()
            .enumerate()
            .find(|(_, (entry, _))| entry == connection)
            .unwrap();
        self.dials.lock().unwrap().push(Dialled {
            index,
            at: self.epoch.elapsed(),
            beside,
        });
        let unfinished = Unfinished(&self.abandoned, index);
        let dialled = match script {
            Scripted::Confirms => Ok(test_support::confirming_channel().await),
            Scripted::ConfirmsAfter(delay) => {
                delay().await;
                Ok(test_support::confirming_channel().await)
            }
            Scripted::Silent => std::future::pending().await,
            Scripted::Fails => Err(ConnectError::Attempt("scripted failure".into())),
        };
        std::mem::forget(unfinished);
        dialled
    }
}

#[tonic::async_trait]
impl Connector for ScriptedConnector {
    async fn connect(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        self.dial(connection, false).await
    }

    async fn connect_beside(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        self.dial(connection, true).await
    }

    async fn dial_proxy(
        &self,
        _: &Connection,
        _: &str,
        _: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        unreachable!("connect opens no proxy")
    }
}

/// One entry of each transport, with the stagger it is given before the next
/// entry is dialled beside it.
fn staggered_entries() -> [(Connection, Duration); 3] {
    let capability = ployz_core::ManagementCapability::new(
        ployz_core::ManagementIdentity::from_bytes([1; 32]),
        [2; 32],
    );
    [
        (
            Connection::management(capability.to_secret_string()).unwrap(),
            Duration::from_secs(1),
        ),
        (
            Connection::unix("/scripted/entry.sock").unwrap(),
            Duration::from_secs(1),
        ),
        (
            Connection::ssh(SshDestination::parse("user@scripted").unwrap()),
            Duration::from_secs(5),
        ),
    ]
}

fn answering_entry() -> Connection {
    Connection::unix("/scripted/answering.sock").unwrap()
}

#[tokio::test(start_paused = true)]
async fn an_entry_that_confirms_within_its_stagger_is_never_raced() {
    for (first, stagger) in staggered_entries() {
        let connector = ScriptedConnector::new(vec![
            (
                first.clone(),
                Scripted::ConfirmsAfter(Box::new(move || {
                    tokio::time::sleep(stagger - Duration::from_millis(100))
                })),
            ),
            (answering_entry(), Scripted::Confirms),
        ]);
        let client = connect_selected_with(connector.selected(), connector.clone())
            .await
            .unwrap();
        assert_eq!(client.connection(), &first);
        assert_eq!(
            *connector.dials.lock().unwrap(),
            [Dialled {
                index: 0,
                at: Duration::ZERO,
                beside: false
            }],
            "{first}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_silent_entry_is_raced_after_its_stagger_and_dropped_once_another_confirms() {
    for (first, stagger) in staggered_entries() {
        let connector = ScriptedConnector::new(vec![
            (first.clone(), Scripted::Silent),
            (answering_entry(), Scripted::Confirms),
        ]);
        let client = connect_selected_with(connector.selected(), connector.clone())
            .await
            .unwrap();
        assert_eq!(client.connection(), &answering_entry());
        assert_eq!(
            *connector.dials.lock().unwrap(),
            [
                Dialled {
                    index: 0,
                    at: Duration::ZERO,
                    beside: false
                },
                Dialled {
                    index: 1,
                    at: stagger,
                    beside: true
                },
            ],
            "{first}"
        );
        assert_eq!(*connector.abandoned.lock().unwrap(), [0], "{first}");
    }
}

#[tokio::test(start_paused = true)]
async fn in_order_a_slow_entry_is_never_raced() {
    let connector = ScriptedConnector::new(vec![
        (
            Connection::unix("/scripted/0.sock").unwrap(),
            Scripted::ConfirmsAfter(Box::new(|| tokio::time::sleep(Duration::from_secs(4)))),
        ),
        (answering_entry(), Scripted::Confirms),
    ]);
    let client = connect_selected_in_order(connector.selected(), connector.clone())
        .await
        .unwrap();
    assert_eq!(
        client.connection(),
        &Connection::unix("/scripted/0.sock").unwrap()
    );
    assert_eq!(
        *connector.dials.lock().unwrap(),
        [Dialled {
            index: 0,
            at: Duration::ZERO,
            beside: false
        }]
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_entry_hands_over_at_once_and_only_dials_beside_a_live_one() {
    let connector = ScriptedConnector::new(vec![
        (
            Connection::unix("/scripted/0.sock").unwrap(),
            Scripted::Fails,
        ),
        (
            Connection::unix("/scripted/1.sock").unwrap(),
            Scripted::Silent,
        ),
        (
            Connection::unix("/scripted/2.sock").unwrap(),
            Scripted::Fails,
        ),
        (
            answering_entry(),
            Scripted::ConfirmsAfter(Box::new(|| tokio::time::sleep(Duration::from_secs(3)))),
        ),
    ]);
    let client = connect_selected_with(connector.selected(), connector.clone())
        .await
        .unwrap();
    assert_eq!(client.connection(), &answering_entry());
    let second = Duration::from_secs(1);
    assert_eq!(
        *connector.dials.lock().unwrap(),
        [
            Dialled {
                index: 0,
                at: Duration::ZERO,
                beside: false
            },
            Dialled {
                index: 1,
                at: Duration::ZERO,
                beside: false
            },
            Dialled {
                index: 2,
                at: second,
                beside: true
            },
            Dialled {
                index: 3,
                at: second,
                beside: true
            },
        ]
    );
    assert_eq!(*connector.abandoned.lock().unwrap(), [1]);
}

#[tokio::test(start_paused = true)]
async fn equal_tier_remote_entries_spread_while_preserving_tier_order() {
    let management: Vec<Connection> = (1u8..=4)
        .map(|byte| {
            let capability = ployz_core::ManagementCapability::new(
                ployz_core::ManagementIdentity::from_bytes([byte; 32]),
                [byte; 32],
            );
            Connection::management(capability.to_secret_string()).unwrap()
        })
        .collect();
    let ssh: Vec<Connection> = (1..=3)
        .map(|n| Connection::ssh(SshDestination::parse(format!("user@host-{n}")).unwrap()))
        .collect();

    let mut chosen_management = std::collections::BTreeSet::new();
    for _ in 0..32 {
        let mut entries: Vec<_> = management
            .iter()
            .cloned()
            .map(|c| (c, Scripted::Confirms))
            .collect();
        entries.extend(ssh.iter().cloned().map(|c| (c, Scripted::Confirms)));
        let connector = ScriptedConnector::new(entries);
        let client = connect_selected_with(connector.selected(), connector.clone())
            .await
            .unwrap();
        let dialed = connector.dials.lock().unwrap();
        assert_eq!(dialed.len(), 1);
        let picked = dialed.first().unwrap().index;
        assert!(
            picked < management.len(),
            "higher-priority Management tier must run before Ssh fallback"
        );
        assert_eq!(Some(client.connection()), management.get(picked));
        chosen_management.insert(picked);
    }
    assert!(
        chosen_management.len() > 1,
        "equal Management entries should spread across calls"
    );

    let mut chosen_ssh = std::collections::BTreeSet::new();
    for _ in 0..32 {
        let mut entries: Vec<_> = management
            .iter()
            .cloned()
            .map(|c| (c, Scripted::Fails))
            .collect();
        entries.extend(ssh.iter().cloned().map(|c| (c, Scripted::Confirms)));
        let connector = ScriptedConnector::new(entries);
        let client = connect_selected_with(connector.selected(), connector.clone())
            .await
            .unwrap();
        let dialed = connector.dials.lock().unwrap();
        assert_eq!(dialed.len(), management.len() + 1);
        assert!(
            dialed
                .iter()
                .take(management.len())
                .all(|d| d.index < management.len()),
            "every Management entry must be tried before falling back to Ssh"
        );
        let picked = dialed.last().unwrap().index;
        assert!(picked >= management.len());
        assert_eq!(
            Some(client.connection()),
            ssh.get(picked - management.len())
        );
        chosen_ssh.insert(picked);
    }
    assert_eq!(
        chosen_ssh,
        std::collections::BTreeSet::from([management.len()]),
        "Ssh entries should preserve deterministic context order (founder first)"
    );

    for _ in 0..8 {
        let entries: Vec<_> = management
            .iter()
            .cloned()
            .map(|c| (c, Scripted::Confirms))
            .collect();
        let connector = ScriptedConnector::new(entries);
        let client = connect_selected_in_order(connector.selected(), connector.clone())
            .await
            .unwrap();
        assert_eq!(Some(client.connection()), management.first());
    }
}

#[test]
fn a_dropped_connection_keeps_the_network_reason_as_the_deepest_cause() {
    #[derive(Debug, thiserror::Error)]
    #[error("transport error")]
    struct Transport(#[source] std::io::Error);

    let mut status = tonic::Status::unavailable("transport error");
    status.set_source(std::sync::Arc::new(Transport(std::io::Error::new(
        std::io::ErrorKind::ConnectionReset,
        "connection reset by peer",
    ))));
    let error = TransportError::from(status);
    assert_eq!(error.to_string(), "transport error");
    assert_eq!(error_chain::causes(&error), ["connection reset by peer"]);
}

const MACHINE_2: &str = "22222222222222222222222222222222";

async fn prepare_volumes_answered_with(answer: Result<RpcError, tonic::Status>) -> RpcError {
    let (mut client, server) = crate::connect::test_support::rpc_client(move |_| {
        let answer = answer.clone();
        async move {
            let error = answer?;
            Ok(tonic::Response::new(
                ployz_core::RpcResponse::from(error).encode().unwrap(),
            ))
        }
    })
    .await;
    client.enter_at(ployz_core::MachineId::parse(MACHINE_2).unwrap());
    let error = client
        .call_shared::<ployz_core::op::PrepareVolumes>(
            ployz_core::PrepareVolumesRequest {
                specs: Vec::new(),
                deploy_lease: None,
            },
            Call::once().to(&MachineTarget::parse(MACHINE_2).unwrap()),
        )
        .await
        .map_err(crate::connect::rpc_error)
        .unwrap_err();
    server.abort();
    error
}

#[tokio::test]
async fn a_bare_unimplemented_status_names_the_capability_and_the_target() {
    let error = prepare_volumes_answered_with(Err(tonic::Status::unimplemented(""))).await;
    assert_eq!(error.code, RpcErrorCode::Unsupported);
    assert_eq!(
        error.details,
        json!({ "capability": "ployz.storage.prepare.v1", "target": MACHINE_2 })
    );

    let tail = TransportError::from(tonic::Status::unimplemented("")).name_refusal(
        ployz_core::op::TailLogs::PATH,
        &MachineTarget::parse("machine-2").unwrap(),
    );
    assert_eq!(
        tail.to_rpc_error().details.get("capability"),
        Some(&json!("ployz.logs.tail.v1"))
    );
}

#[tokio::test]
async fn a_daemon_refusal_keeps_its_own_sentence() {
    let refusal = RpcError::unsupported("this Machine cannot host a mounted Provisioned Volume");
    assert_eq!(
        prepare_volumes_answered_with(Ok(refusal.clone())).await,
        refusal
    );
}

#[test]
fn other_statuses_and_unknown_routes_stay_unnamed() {
    let target = MachineTarget::parse("machine-2").unwrap();
    let unavailable = TransportError::from(tonic::Status::unavailable("down"))
        .name_refusal(ployz_core::op::PrepareVolumes::PATH, &target);
    assert_eq!(unavailable.to_rpc_error().details, Value::Null);

    let unknown_route = TransportError::from(tonic::Status::unimplemented(""))
        .name_refusal("/other.Service/Inspect", &target);
    assert_eq!(unknown_route.to_rpc_error().details, Value::Null);
}

#[tokio::test]
async fn the_transport_child_leaves_the_terminal_process_group() {
    use tokio::io::AsyncReadExt as _;
    let mut child = spawn_child(
        Path::new("sh"),
        &["-c".to_owned(), "ps -o pid=,pgid= -p $$".to_owned()],
    )
    .unwrap();
    let mut out = String::new();
    child.read_to_string(&mut out).await.unwrap();
    let ids: Vec<&str> = out.split_whitespace().collect();
    assert_eq!(ids.len(), 2, "pid and process group: {out:?}");
    assert_eq!(
        ids.first(),
        ids.last(),
        "the child leads its own process group"
    );
}

#[test]
fn a_call_that_lost_its_answer_outlasts_a_retry_that_never_reached_the_target() {
    let lost = || {
        ConnectError::from(tonic::Status::from_error(Box::new(io::Error::new(
            io::ErrorKind::NotConnected,
            "connection lost",
        ))))
    };
    let unreached = || ConnectError::Io(io::Error::new(io::ErrorKind::TimedOut, "SSH timed out"));

    let error = keep_lost_call(Some(lost()), unreached());
    assert!(error.unreplied(), "{error}");

    let answered = keep_lost_call(
        Some(lost()),
        ConnectError::from(tonic::Status::unavailable("Machine is not participating")),
    );
    assert!(
        answered.target_replied(),
        "a later answer stands: {answered}"
    );
    assert!(!keep_lost_call(None, unreached()).unreplied());

    let refused_key = {
        use std::os::unix::process::ExitStatusExt;
        ConnectError::SshProbe {
            target: crate::shown::Shown::placeholder("host"),
            status: std::process::ExitStatus::from_raw(255 << 8),
            failure: SshFailure::Auth,
        }
    };
    let kept = keep_lost_call(Some(lost()), refused_key);
    assert_eq!(kept.retry(), ployz_core::Retry::Never, "{kept}");
}

#[test]
fn a_closed_session_does_not_outlast_a_later_silence() {
    let closed = || {
        ConnectError::Rpc(TransportError {
            origin: Origin::SessionClosed,
            ..TransportError::from(tonic::Status::unavailable("transport error"))
        })
    };
    let machine = MachineId::parse("b".repeat(32)).unwrap();
    // As `Client::repeat`: the closed session first, then the redialled target is silent.
    let error = closed();
    assert!(!error.target_replied(), "no daemon sent it");
    assert!(
        !error.unreplied(),
        "it never left, so it cannot have landed"
    );
    let kept = ConnectError::Rpc(TransportError::budget_expired(
        "target Machine RPC timed out",
    ));
    assert!(kept.target_unanswered(), "{kept}");
    let error = crate::cluster::answered_by(&machine, kept);
    assert!(!on_closed_session(&error), "{error:?}");
    assert_eq!(
        error.code.retry(),
        Retry::Now,
        "the Deploy waits out the target"
    );
}

#[test]
fn a_named_context_without_a_config_is_not_found_rather_than_unconfigured() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.yaml");
    let socket = dir.path().join("ployzd.sock");
    fs::write(&socket, "").unwrap();
    let error = resolve_connections(&config, None, Some("foo"), &socket).unwrap_err();
    assert!(
        matches!(
            &error,
            ConnectError::Context(ContextError::ContextNotFound { name, path })
                if name.as_str() == "foo" && path == &config
        ),
        "{error:?}"
    );
    let selected = resolve_connections(&config, None, None, &socket).unwrap();
    assert_eq!(selected.source, ConnectionSource::LocalSocket);
}

/// Reads the client's HTTP/2 stream until a request's HEADERS frame arrives.
async fn request_headers(daemon: &mut (impl tokio::io::AsyncRead + Unpin)) {
    use tokio::io::AsyncReadExt as _;
    let mut preface = [0; 24];
    daemon.read_exact(&mut preface).await.unwrap();
    loop {
        let mut header = [0; 9];
        daemon.read_exact(&mut header).await.unwrap();
        let length = u32::from_be_bytes([0, header[0], header[1], header[2]]);
        let mut payload = vec![0; length as usize];
        daemon.read_exact(&mut payload).await.unwrap();
        if header[3] == 0x1 {
            return;
        }
    }
}

#[tokio::test]
async fn a_call_after_the_stream_closed_is_marked_and_stays_unavailable() {
    let (client, mut daemon) = tokio::io::duplex(1024);
    let channel = connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    let mut rpc = ployz_core::MachineRpcClient::new(channel);
    let describe = || {
        ployz_core::op::DescribeContract::into_request(ployz_core::DescribeContractRequest {})
            .encode()
            .unwrap()
    };
    let mut in_flight = rpc.clone();
    let in_flight = tokio::spawn(async move { in_flight.describe_contract(describe()).await });
    request_headers(&mut daemon).await;
    drop(daemon);
    let lost = TransportError::from(in_flight.await.unwrap().unwrap_err());
    assert!(lost.origin != Origin::SessionClosed, "{lost:?}");
    assert!(
        lost.unanswered,
        "the first call may have reached the daemon"
    );

    let closed = TransportError::from(rpc.describe_contract(describe()).await.unwrap_err());
    assert!(closed.origin == Origin::SessionClosed, "{closed:?}");
    assert!(!closed.unanswered, "a call on a closed session never left");
    let connect = ConnectError::Rpc(closed);
    assert_eq!(connect.retry(), Retry::Now, "a redial opens a new stream");
    assert!(!connect.target_replied(), "no daemon sent it");
    let error = rpc_error(connect);
    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert!(on_closed_session(&error), "{error:?}");
    assert_eq!(error.details, closed_session_error().details);
    assert!(
        error_chain::row(&error).contains("connection to the daemon closed"),
        "{error:?}"
    );
}

#[test]
fn a_broken_pipe_is_not_a_closed_session() {
    let status = tonic::Status::from_error(Box::new(io::Error::new(
        io::ErrorKind::BrokenPipe,
        "stream closed because of a broken pipe",
    )));
    let error = TransportError::from(status);
    assert!(error.origin != Origin::SessionClosed, "{error:?}");
    assert!(error.unanswered);
    assert!(!on_closed_session(&error.to_rpc_error()));
}

#[test]
fn a_restarting_target_is_still_resent() {
    for error in [
        ConnectError::Io(io::Error::from(io::ErrorKind::ConnectionRefused)),
        ConnectError::from(tonic::Status::unavailable("daemon is restarting")),
    ] {
        let error = rpc_error(error);
        assert_eq!(error.code.retry(), Retry::Now, "{error:?}");
    }
}

/// Holds one call open on `client` for up to an hour: how long it took to fail, or
/// `None` if it was still open.
async fn held_call(client: tokio::io::DuplexStream) -> Option<Duration> {
    let channel = connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    let mut rpc = ployz_core::MachineRpcClient::new(channel);
    let request =
        ployz_core::op::DescribeContract::into_request(ployz_core::DescribeContractRequest {})
            .encode()
            .unwrap();
    let started = tokio::time::Instant::now();
    let held = tokio::time::timeout(Duration::from_secs(3600), rpc.describe_contract(request));
    held.await.ok().map(|reply| {
        assert!(reply.is_err(), "a held call cannot succeed");
        started.elapsed()
    })
}

#[tokio::test(start_paused = true)]
async fn a_call_to_a_daemon_that_went_silent_fails_within_its_keepalive_bound() {
    let (client, _silent_daemon) = tokio::io::duplex(64 * 1024);
    let failed_after = held_call(client)
        .await
        .expect("a silent daemon held the call for an hour");
    assert!(
        (KEEP_ALIVE_TIMEOUT..=KEEP_ALIVE_INTERVAL + KEEP_ALIVE_TIMEOUT).contains(&failed_after),
        "failed after {failed_after:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_resend_after_a_keepalive_timeout_ends_on_the_closed_session() {
    let (client, _silent_daemon) = tokio::io::duplex(64 * 1024);
    let channel = connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    let mut rpc = ployz_core::MachineRpcClient::new(channel);
    let describe = || {
        ployz_core::op::DescribeContract::into_request(ployz_core::DescribeContractRequest {})
            .encode()
            .unwrap()
    };
    let timed_out = rpc_error(ConnectError::from(
        rpc.describe_contract(describe()).await.unwrap_err(),
    ));
    assert!(
        error_chain::row(&timed_out).contains("keep-alive timed out"),
        "{timed_out:?}"
    );
    let resent = rpc_error(ConnectError::from(
        rpc.describe_contract(describe()).await.unwrap_err(),
    ));
    assert!(on_closed_session(&resent), "{resent:?}");
}

#[tokio::test(start_paused = true)]
async fn a_daemon_that_answers_pings_may_hold_a_call_for_an_hour() {
    let (client, daemon) = tokio::io::duplex(64 * 1024);
    tokio::spawn(
        hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .serve_connection(
                TokioIo::new(daemon),
                hyper::service::service_fn(|_| {
                    std::future::pending::<Result<http::Response<String>, io::Error>>()
                }),
            ),
    );
    assert_eq!(held_call(client).await, None);
}

/// Moves bytes from `from` to `to` at `bytes_per_second`, as a slow link drains the
/// buffers in front of it.
async fn drain_slowly(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    bytes_per_second: usize,
) -> io::Result<()> {
    use tokio::io::AsyncReadExt;
    let per_tick = bytes_per_second / 10;
    loop {
        let mut chunk = vec![0; per_tick];
        let read = from.read(&mut chunk).await?;
        if read == 0 {
            return to.shutdown().await;
        }
        chunk.truncate(read);
        to.write_all(&chunk).await?;
        let share = u32::try_from(read * 1000 / per_tick).expect("a read fits its buffer");
        tokio::time::sleep(Duration::from_micros(100) * share).await;
    }
}

/// A client end and a daemon end joined by 4 MiB of buffering each way, as ssh and TCP
/// buffer, with one direction slowed to `bytes_per_second`.
fn slow_link(
    slow: Direction,
    bytes_per_second: usize,
) -> (tokio::io::DuplexStream, tokio::io::DuplexStream) {
    let (client, client_far) = tokio::io::duplex(4 * 1024 * 1024);
    let (daemon, daemon_far) = tokio::io::duplex(4 * 1024 * 1024);
    let (mut uplink, mut downlink) = tokio::io::split(client_far);
    let (mut from_daemon, mut to_daemon) = tokio::io::split(daemon_far);
    match slow {
        Direction::Up => {
            tokio::spawn(drain_slowly(uplink, to_daemon, bytes_per_second));
            tokio::spawn(async move { tokio::io::copy(&mut from_daemon, &mut downlink).await });
        }
        Direction::Down => {
            tokio::spawn(async move { tokio::io::copy(&mut uplink, &mut to_daemon).await });
            tokio::spawn(drain_slowly(from_daemon, downlink, bytes_per_second));
        }
    }
    (client, daemon)
}

enum Direction {
    Up,
    Down,
}

/// Serves `daemon` with the window the daemon advertises.
fn serve<F, R>(daemon: tokio::io::DuplexStream, handle: F)
where
    F: Fn(http::Request<hyper::body::Incoming>) -> R + Send + 'static,
    R: Future<Output = Result<http::Response<http_body_util::Full<bytes::Bytes>>, io::Error>>
        + Send
        + 'static,
{
    tokio::spawn(
        hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .initial_connection_window_size(ployz_core::RPC_CONNECTION_WINDOW_BYTES)
            .initial_stream_window_size(ployz_core::RPC_STREAM_WINDOW_BYTES)
            .serve_connection(TokioIo::new(daemon), hyper::service::service_fn(handle)),
    );
}

/// Sends `body` on a channel held for the whole call, as the CLI holds its channel:
/// once every handle is gone, hyper stops pinging and a test would prove nothing.
async fn call(
    client: tokio::io::DuplexStream,
    body: Vec<u8>,
) -> (Channel, http::Response<tonic::body::Body>) {
    let mut channel = connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    let response = send(&mut channel, "/call", body).await;
    (channel, response)
}

/// Sends `body` to `path` on an open channel.
async fn send(
    channel: &mut Channel,
    path: &str,
    body: Vec<u8>,
) -> http::Response<tonic::body::Body> {
    use http_body_util::BodyExt;
    let body = http_body_util::Full::new(bytes::Bytes::from(body)).map_err(|never| match never {});
    let request = http::Request::post(format!("http://[::]:50051{path}"))
        .body(tonic::body::Body::new(body))
        .unwrap();
    let ready = tower::ServiceExt::ready(channel).await.unwrap();
    tower::Service::call(ready, request).await.unwrap()
}

#[tokio::test(start_paused = true)]
async fn an_upload_over_a_20_kb_per_second_uplink_finishes() {
    use http_body_util::BodyExt;
    const UPLOAD: usize = 2 * 1024 * 1024;
    let (client, daemon) = slow_link(Direction::Up, 20 * 1024);
    serve(daemon, |request| async {
        let received = request.into_body().collect().await.unwrap().to_bytes();
        Ok(http::Response::new(received.len().to_string().into()))
    });
    let (_channel, response) = call(client, vec![0; UPLOAD]).await;
    let received = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(received, UPLOAD.to_string());
}

#[tokio::test(start_paused = true)]
async fn a_download_left_unread_on_a_20_kb_per_second_downlink_finishes() {
    use http_body_util::BodyExt;
    const DOWNLOAD: usize = 3 * 1024 * 1024;
    let (client, daemon) = slow_link(Direction::Down, 20 * 1024);
    serve(daemon, |_| async {
        Ok(http::Response::new(vec![0; DOWNLOAD].into()))
    });
    let (_channel, response) = call(client, Vec::new()).await;
    tokio::time::sleep(Duration::from_secs(120)).await;
    let received = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(received.len(), DOWNLOAD);
}

#[tokio::test(start_paused = true)]
async fn a_log_stream_left_unread_leaves_room_for_the_next_call() {
    use http_body_util::BodyExt;
    let (client, daemon) = tokio::io::duplex(16 * 1024 * 1024);
    serve(daemon, |request| async move {
        let size = if request.uri().path() == "/logs" {
            8 * 1024 * 1024
        } else {
            1
        };
        Ok(http::Response::new(vec![0; size].into()))
    });
    let mut channel = connect_stream(client, Duration::from_secs(5))
        .await
        .unwrap();
    let _unread_logs = send(&mut channel, "/logs", Vec::new()).await;
    let grant = tokio::time::timeout(Duration::from_secs(10), async {
        send(&mut channel, "/grant", Vec::new())
            .await
            .into_body()
            .collect()
            .await
    })
    .await;
    assert!(
        matches!(grant, Ok(Ok(_))),
        "the unread log stream starved the next call: {grant:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_server_unanswered_through_cloud_may_be_offline_or_filtered_not_only_stopped() {
    let [(relayed, _), (socket, _), _] = staggered_entries();
    for (entry, said) in [
        (
            relayed,
            "Server machine-1 isn't answering through Ployz Cloud. Check that it is online, its \
             Ployz daemon is running, and its outgoing https isn't filtered, then retry.",
        ),
        (
            socket,
            "Server machine-1 isn't answering. Check that its Ployz daemon is running, then retry.",
        ),
    ] {
        let connector =
            ScriptedConnector::new(vec![(entry.with_name("machine-1"), Scripted::Fails)]);
        let Err(error) = connect_selected_with(connector.selected(), connector.clone()).await
        else {
            panic!("a failing entry connected");
        };
        assert_eq!(error.to_string(), said);
    }
}

#[tokio::test]
async fn an_ssh_session_that_fails_names_what_it_said_on_stderr() {
    let program = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ssh");
    let selected = |host: &str| SelectedConnections {
        source: ConnectionSource::Direct,
        connections: vec![Connection::ssh(SshDestination::parse(host).unwrap())],
    };

    let refused = connect_selected_with(
        selected("user@refused"),
        Arc::new(SystemConnector::new(program)),
    )
    .await
    .err()
    .expect("a refusing daemon must fail the connect");
    let text = error_chain::row(&refused);
    assert!(
        text.contains("ployzd refused to start: refusing to change the retained WireGuard interface: the existing device listen port differs from the mesh port; safe recovery: delete ployz-wg"),
        "{text}"
    );
    assert!(!text.contains("Permanently added"), "{text}");
    // A refusal is final, so a wait for the daemon to start stops on it (#3703).
    assert!(!refused.is_start_retryable(), "{text}");
    // Other waits still retry it: an upgrade's compensation clears it on its own.
    assert_ne!(refused.retry(), Retry::Never, "{text}");
    let waited = crate::setup_retry::run(
        &mut (),
        &crate::transport::WaitNotices,
        "Waiting for the participating phase",
        Duration::from_secs(5),
        ConnectError::is_start_retryable,
        async |()| {
            connect_selected_with(
                selected("user@refused"),
                Arc::new(SystemConnector::new(program)),
            )
            .await
        },
    )
    .await;
    assert!(matches!(
        waited,
        Err(crate::setup_retry::Error::Permanent(_))
    ));

    let closed = connect_selected_with(
        selected("user@closed"),
        Arc::new(SystemConnector::new(program)),
    )
    .await
    .err()
    .expect("a session that closes unanswered must fail the connect");
    let text = error_chain::row(&closed);
    assert!(!text.contains("Permanently added"), "{text}");
    assert!(closed.is_start_retryable(), "{text}");
}

#[test]
fn a_start_wait_ends_on_a_refusal_but_waits_out_a_daemon_that_is_only_down() {
    let socket = |message: &str| {
        ConnectError::Io(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            message.to_owned(),
        ))
    };
    let tried = |attempts, error| ConnectError::AllFailed {
        relayed: false,
        selection: ConnectionSource::Direct,
        attempts,
        server: None,
        retry: Retry::AfterRestart,
        reached: false,
        last: Some(Box::new(error)),
    };
    // An older ployzd's dial-stdio never names a refusal, so its wait runs as before.
    let down = "Machine API socket did not become ready: Connection refused (os error 111)";
    let refused = format!(
        "{down}; {}refusing to change ployz-wg",
        ployz_core::STARTUP_REFUSED
    );
    for (error, waits) in [
        (ConnectError::EntryNotReady, true),
        (socket(down), true),
        (tried(1, socket(down)), true),
        (socket(&refused), false),
        (tried(1, socket(&refused)), false),
        // Another Server may still come up.
        (tried(2, socket(&refused)), true),
    ] {
        assert_eq!(error.is_start_retryable(), waits, "{error}");
        assert_ne!(error.retry(), Retry::Never, "{error}");
    }
}

#[tokio::test]
async fn a_child_stream_ends_with_the_last_line_of_a_failed_child() {
    use tokio::io::AsyncReadExt as _;
    let mut failed = spawn_session(
        Path::new("sh"),
        &[
            "-c".into(),
            "echo note >&2; echo 'ployzd refused to start: refusing' >&2; exit 1".into(),
        ],
        None,
    )
    .unwrap();
    let error = failed.read_to_end(&mut Vec::new()).await.unwrap_err();
    assert_eq!(error.to_string(), "ployzd refused to start: refusing");

    let mut clean = spawn_session(
        Path::new("sh"),
        &["-c".into(), "echo note >&2".into()],
        None,
    )
    .unwrap();
    assert_eq!(clean.read_to_end(&mut Vec::new()).await.unwrap(), 0);
}

#[tokio::test]
async fn a_local_daemon_that_refused_to_start_names_its_refusal() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ployz.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let refused = root.path().join(ployz_core::STARTUP_REFUSAL_FILE);
    tokio::spawn(async move {
        // As a refusing start does: record why, then close what it accepted.
        let (stream, _) = listener.accept().await.unwrap();
        fs::write(
            &refused,
            "refusing to change the retained WireGuard interface\n",
        )
        .unwrap();
        drop(stream);
    });
    let selected = SelectedConnections {
        source: ConnectionSource::Direct,
        connections: vec![Connection::unix(&path).unwrap()],
    };

    let error = connect_selected_with(selected, Arc::new(SystemConnector::default()))
        .await
        .err()
        .expect("a refusing daemon must fail the connect");

    let text = error_chain::row(&error);
    assert!(
        text.contains(
            "ployzd refused to start: refusing to change the retained WireGuard interface"
        ),
        "{text}"
    );
    assert!(!error.is_start_retryable(), "{text}");
}

/// Dials the local socket, then hands the channel over only once its daemon
/// stopped reading, so the first call's own write is what fails.
struct DialsBeforeTheRefusal(std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>);

#[tonic::async_trait]
impl Connector for DialsBeforeTheRefusal {
    async fn connect(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        let Transport::Unix(path) = connection.transport() else {
            unreachable!("the test dials a local socket")
        };
        let channel = connect_local(path).await?;
        let refused = self.0.lock().unwrap().take().unwrap();
        refused.await.unwrap();
        Ok(channel)
    }

    async fn dial_proxy(
        &self,
        _: &Connection,
        _: &str,
        _: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        unreachable!("connect opens no proxy")
    }
}

/// A refusing start can stop the socket while the first call is being written. h2
/// then fails the call with its own broken pipe, which drops the words
/// [`LocalDaemon`] attached, so the connect reads the refusal itself (#3715).
#[tokio::test]
async fn a_local_daemon_that_refused_mid_call_names_its_refusal() {
    use tokio::io::AsyncReadExt as _;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ployz.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let record = root.path().join(ployz_core::STARTUP_REFUSAL_FILE);
    let (refused, dialled) = tokio::sync::oneshot::channel();
    let (done, held) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        // The client preface and SETTINGS end the dial; no call has started yet.
        let mut preface = [0; 24];
        stream.read_exact(&mut preface).await.unwrap();
        loop {
            let mut header = [0; 9];
            stream.read_exact(&mut header).await.unwrap();
            let length = u32::from_be_bytes([0, header[0], header[1], header[2]]);
            let mut payload = vec![0; usize::try_from(length).unwrap()];
            stream.read_exact(&mut payload).await.unwrap();
            if header[3] == 0x4 {
                break;
            }
        }
        fs::write(
            &record,
            "refusing to change the retained WireGuard interface\n",
        )
        .unwrap();
        // Stop reading but keep the socket open, so the client sees no end to read
        // and fails on writing the call.
        let stream = stream.into_std().unwrap();
        stream.shutdown(std::net::Shutdown::Read).unwrap();
        refused.send(()).unwrap();
        let _ = held.await;
        drop(stream);
    });
    let selected = SelectedConnections {
        source: ConnectionSource::Direct,
        connections: vec![Connection::unix(&path).unwrap()],
    };

    let error = connect_selected_with(
        selected,
        Arc::new(DialsBeforeTheRefusal(std::sync::Mutex::new(Some(dialled)))),
    )
    .await
    .err()
    .expect("a refusing daemon must fail the connect");
    drop(done);

    let text = error_chain::row(&error);
    assert_eq!(
        text.matches(
            "ployzd refused to start: refusing to change the retained WireGuard interface"
        )
        .count(),
        1,
        "{text}"
    );
    // A start wait stops on it (#3703).
    assert!(!error.is_start_retryable(), "{text}");
}

#[tokio::test]
async fn a_forward_ends_when_its_stdout_closes_though_ssh_lives_on() {
    use tokio::io::AsyncReadExt as _;
    // `ssh -W` keeps running after the target closes, until our side closes.
    let mut forward = spawn_child(
        Path::new("sh"),
        &[
            "-c".into(),
            "printf response; exec 1>&-; cat >/dev/null".into(),
        ],
    )
    .unwrap();
    let mut read = Vec::new();
    tokio::time::timeout(Duration::from_millis(500), forward.read_to_end(&mut read))
        .await
        .expect("EOF waited on the child")
        .unwrap();
    assert_eq!(read, b"response");
}

/// Dials each entry to its own Machine, holding the Sealing Key its script names.
struct ClusterConnector {
    entries: Vec<(Connection, MachineId, Option<ployz_core::Sealing>)>,
    /// Entries whose daemon confirms but never answers Inspect.
    silent: Vec<usize>,
    /// Entries whose Machine record names their daemon's release.
    versions: Vec<(usize, &'static str)>,
    /// Whether every daemon tells its Sealing in its confirmation.
    confirms: bool,
}

impl ClusterConnector {
    fn selected(&self) -> SelectedConnections {
        SelectedConnections {
            source: ConnectionSource::Cloud,
            connections: self
                .entries
                .iter()
                .map(|(entry, _, _)| entry.clone())
                .collect(),
        }
    }

    async fn dial(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        let (index, (_, id, sealing)) = self
            .entries
            .iter()
            .enumerate()
            .find(|(_, (entry, _, _))| entry == connection)
            .unwrap();
        let answers = if self.silent.contains(&index) {
            test_support::Answers::Nothing
        } else if self.confirms {
            test_support::Answers::Confirmation
        } else {
            test_support::Answers::Inspect
        };
        let version = self
            .versions
            .iter()
            .find_map(|(entry, version)| (*entry == index).then_some(*version));
        Ok(test_support::sealed_channel(*id, *sealing, version, answers).await)
    }
}

#[tonic::async_trait]
impl Connector for ClusterConnector {
    async fn connect(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        self.dial(connection).await
    }

    async fn connect_beside(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        self.dial(connection).await
    }

    async fn dial_proxy(
        &self,
        _: &Connection,
        _: &str,
        _: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        unreachable!("connect opens no proxy")
    }
}

fn held(byte: u8) -> Option<ployz_core::Sealing> {
    Some(ployz_core::Sealing::Held {
        public_key: ployz_core::SealingPublicKey::from_bytes([byte; 32]),
    })
}

fn expecting(byte: u8, allow_unverified: bool) -> ClusterExpectation {
    ClusterExpectation {
        sealing_public_key: ployz_core::SealingPublicKey::from_bytes([byte; 32]),
        allow_unverified,
    }
}

#[test]
fn an_entrys_sealing_state_decides_whether_it_is_this_cluster() {
    let key = |byte| ployz_core::SealingPublicKey::from_bytes([byte; 32]);
    let awaits = |byte| {
        Some(ployz_core::Sealing::AwaitsRecovery {
            public_key: key(byte),
        })
    };
    let id = MachineId::parse("a".repeat(32)).unwrap();
    let predates = || Some(ployz_core::MachineVersion::parse("0.3.2").unwrap());
    let outcome = |sealing, allow_unverified, predates| match expecting(1, allow_unverified)
        .check(id, sealing, predates)
    {
        Ok(check) if check.verified => "verified".to_owned(),
        Ok(_) => "unchecked".to_owned(),
        Err(error) => format!("{error:?}"),
    };
    for allow in [false, true] {
        assert_eq!(outcome(held(1), allow, None), "verified");
        assert_eq!(outcome(awaits(1), allow, None), "verified");
        assert_eq!(
            outcome(held(2), allow, None),
            format!("ClusterMismatch {{ machine_id: {id:?} }}")
        );
        assert_eq!(
            outcome(awaits(2), allow, predates()),
            format!("ClusterMismatch {{ machine_id: {id:?} }}")
        );
    }
    let needs_access = Some(ployz_core::Sealing::NeedsAccess);
    assert_eq!(outcome(needs_access, true, None), "unchecked");
    assert_eq!(outcome(None, true, predates()), "unchecked");
    assert_eq!(
        outcome(needs_access, false, predates()),
        format!("ClusterUnverified {{ machine_id: {id:?} }}")
    );
    assert_eq!(
        outcome(None, false, None),
        format!("ClusterUnverified {{ machine_id: {id:?} }}")
    );
    assert!(outcome(None, false, predates()).starts_with("PredatesSealing"));
}

fn cluster_entries(
    sealings: Vec<Option<ployz_core::Sealing>>,
) -> (Arc<ClusterConnector>, Vec<MachineId>) {
    cluster_entries_silent(sealings, Vec::new())
}

fn cluster_entries_confirming(
    sealings: Vec<Option<ployz_core::Sealing>>,
) -> (Arc<ClusterConnector>, Vec<MachineId>) {
    let (connector, ids) = cluster_entries(sealings);
    let connector = Arc::into_inner(connector).unwrap();
    (
        Arc::new(ClusterConnector {
            confirms: true,
            ..connector
        }),
        ids,
    )
}

fn cluster_entries_silent(
    sealings: Vec<Option<ployz_core::Sealing>>,
    silent: Vec<usize>,
) -> (Arc<ClusterConnector>, Vec<MachineId>) {
    let ids: Vec<MachineId> = sealings.iter().map(|_| MachineId::random()).collect();
    let entries = sealings
        .into_iter()
        .zip(&ids)
        .enumerate()
        .map(|(index, (sealing, id))| {
            (
                Connection::unix(format!("/scripted/cluster-{index}.sock")).unwrap(),
                *id,
                sealing,
            )
        })
        .collect();
    (
        Arc::new(ClusterConnector {
            entries,
            silent,
            versions: Vec::new(),
            confirms: false,
        }),
        ids,
    )
}

#[tokio::test(start_paused = true)]
async fn a_dial_leaves_an_entry_of_another_cluster_for_one_of_its_own() {
    let (connector, ids) = cluster_entries(vec![held(9), held(7)]);
    let client =
        connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, false))
            .await
            .unwrap();
    let own = connector.entries.get(1).map(|(entry, _, _)| entry);
    assert_eq!(Some(client.connection()), own);
    assert_eq!(
        client.cluster(),
        Some(&ClusterCheck {
            verified: true,
            foreign: ids.first().copied().into_iter().collect()
        })
    );
}

#[tokio::test(start_paused = true)]
async fn a_dial_reaching_only_another_cluster_fails() {
    let (connector, ids) = cluster_entries(vec![held(9)]);
    let refused =
        connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, false))
            .await;
    let Err(ConnectError::AllFailed {
        last: Some(last), ..
    }) = refused
    else {
        panic!("a foreign Cluster must not be connected");
    };
    assert!(
        matches!(*last, ConnectError::ClusterMismatch { machine_id } if Some(&machine_id) == ids.first())
    );
}

/// How a Server on a route Cloud picked answers a proof of the Cluster's Sealing Key.
#[derive(Clone, Copy)]
enum Prover {
    /// It holds the key with this secret.
    Holds([u8; 32]),
    /// It reports that secret's public key and hands the proof to a Server that holds the
    /// key, over a connection made with Cloud's own client key.
    Relays([u8; 32]),
    /// It reports that secret's public key and makes a nonce up.
    MakesUp([u8; 32]),
    /// It reports that secret's public key from a release with no proof to give.
    Old([u8; 32]),
    Keyless,
    /// It proves the Cluster of its own that the first secret opens, then names the other's.
    Switches([u8; 32], [u8; 32]),
}

impl Prover {
    fn sealing(self) -> ployz_core::Sealing {
        match self {
            Self::Holds(secret)
            | Self::Relays(secret)
            | Self::MakesUp(secret)
            | Self::Old(secret)
            | Self::Switches(secret, _) => ployz_core::Sealing::Held {
                public_key: sealing_key(secret),
            },
            Self::Keyless => ployz_core::Sealing::NeedsAccess,
        }
    }

    fn prove(self, proof: &ployz_core::ClusterProof) -> Option<ployz_core::ProofNonce> {
        let opened = |secret, client: ployz_core::ClientKey| {
            ployz_core::hpke_suite::open(
                ployz_core::hpke_suite::OpenAs::Base,
                &secret,
                ployz_core::separation::CLUSTER_PROOF,
                client.as_bytes(),
                proof.as_bytes(),
            )
            .map(|nonce| {
                ployz_core::ProofNonce::from_bytes(nonce.as_slice().try_into().expect("a nonce"))
            })
            .ok()
        };
        match self {
            Self::Holds(secret) | Self::Switches(secret, _) => opened(secret, client_key(DEVICE)),
            Self::Relays(secret) => opened(secret, client_key(CLOUDS_OWN)),
            Self::MakesUp(_) => Some(ployz_core::ProofNonce::from_bytes([0; 32])),
            Self::Old(_) | Self::Keyless => None,
        }
    }
}

const DEVICE: [u8; 32] = [3; 32];
const CLOUDS_OWN: [u8; 32] = [4; 32];
const CLUSTER: [u8; 32] = [7; 32];
const ANOTHER_CLUSTER: [u8; 32] = [8; 32];

fn client_key(secret: [u8; 32]) -> ployz_core::ClientKey {
    ployz_core::ClientKey::from_bytes(*iroh::SecretKey::from_bytes(&secret).public().as_bytes())
}

fn sealing_key(secret: [u8; 32]) -> ployz_core::SealingPublicKey {
    ployz_core::SealingPublicKey::from_bytes(ployz_core::hpke_suite::public_key(&secret))
}

struct Provers(Vec<(Connection, Prover)>);

impl Provers {
    fn on_clouds_route(provers: &[Prover]) -> Arc<Self> {
        Arc::new(Self(
            (1..)
                .zip(provers)
                .map(|(byte, prover)| {
                    let machine = ployz_core::ManagementIdentity::from_bytes([byte; 32]);
                    let connection =
                        Connection::device_to(machine, DEVICE).with_machine_id(MachineId::random());
                    (connection, *prover)
                })
                .collect(),
        ))
    }

    fn routes(&self) -> Vec<Connection> {
        (self.0.iter())
            .map(|(connection, _)| connection.clone())
            .collect()
    }

    async fn dial(
        self: &Arc<Self>,
        connections: Vec<Connection>,
        pinned: Option<[u8; 32]>,
    ) -> Result<crate::connect::Client, ConnectError> {
        let selected = SelectedConnections {
            source: ConnectionSource::Cloud,
            connections,
        };
        let demand = ClusterDemand::Proves(pinned.map(sealing_key));
        connect_demanding(selected, self.clone(), Some(demand)).await
    }
}

#[tonic::async_trait]
impl Connector for Provers {
    async fn connect(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        let (_, prover) = (self.0.iter())
            .find(|(route, _)| route == connection)
            .expect("a dial goes to a route Cloud named");
        let (prover, machine_id) = (*prover, *connection.machine_id().unwrap());
        let proved = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (client, _) = test_support::rpc_client(move |request| {
            let body = request.into_inner().decode_request().unwrap().body;
            let answer = if let ployz_core::RpcRequestBody::ProveCluster(asked) = body {
                proved.store(true, std::sync::atomic::Ordering::SeqCst);
                match (prover.prove(&asked.proof), prover) {
                    (Some(nonce), _) => {
                        Ok(ployz_core::RpcResponse::from(ployz_core::ClusterProven {
                            nonce,
                        }))
                    }
                    (None, Prover::Old(_)) => Err(tonic::Status::unimplemented("")),
                    (None, _) => Err(tonic::Status::unavailable("It doesn't open.")),
                }
            } else {
                assert!(matches!(
                    body,
                    ployz_core::RpcRequestBody::DescribeContract(_)
                ));
                let sealing = if let Prover::Switches(_, claimed) = prover
                    && proved.load(std::sync::atomic::Ordering::SeqCst)
                {
                    Prover::Holds(claimed).sealing()
                } else {
                    prover.sealing()
                };
                Ok(ployz_core::RpcResponse::from(
                    ployz_core::ContractDescription {
                        attest: None,
                        machine_id,
                        protocol_major: ployz_core::PROTOCOL_MAJOR,
                        daemon_version: "fixture".into(),
                        capabilities: Default::default(),
                        sealing: Some(sealing),
                    },
                ))
            };
            std::future::ready(answer.map(|answer| tonic::Response::new(answer.encode().unwrap())))
        })
        .await;
        Ok(client.test_channel())
    }

    async fn dial_proxy(
        &self,
        _: &Connection,
        _: &str,
        _: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        unreachable!("a proof opens no proxy")
    }
}

#[tokio::test]
async fn a_server_on_clouds_route_is_used_only_once_it_opens_a_nonce_sealed_for_this_device() {
    for (prover, pinned, expected) in [
        (Prover::Holds(CLUSTER), Some(CLUSTER), None),
        (Prover::Holds(CLUSTER), None, None),
        (
            Prover::Holds(ANOTHER_CLUSTER),
            Some(CLUSTER),
            Some(Unproven::OtherKey),
        ),
        (
            Prover::Relays(CLUSTER),
            Some(CLUSTER),
            Some(Unproven::Unopened),
        ),
        (Prover::Relays(CLUSTER), None, Some(Unproven::Unopened)),
        (Prover::MakesUp(CLUSTER), None, Some(Unproven::Unopened)),
        (Prover::Old(CLUSTER), Some(CLUSTER), Some(Unproven::TooOld)),
        (Prover::Keyless, None, Some(Unproven::NoKey)),
    ] {
        let provers = Provers::on_clouds_route(&[prover]);
        let refused = match provers.dial(provers.routes(), pinned).await {
            Ok(_) => None,
            Err(ConnectError::AllFailed {
                last: Some(last), ..
            }) if let ConnectError::ClusterUnproven { why, .. } = *last => Some(why),
            Err(other) => panic!("{other}"),
        };
        assert_eq!(refused, expected);
    }
    // Cloud can name an endpoint of its own over SSH, which carries no client key to seal for.
    let ssh = "root@203.0.113.7".parse::<Connection>().unwrap();
    let provers = Arc::new(Provers(vec![(
        ssh.clone().with_machine_id(MachineId::random()),
        Prover::Holds(CLUSTER),
    )]));
    assert!(provers.dial(provers.routes(), None).await.is_err());
}

#[tokio::test]
async fn every_server_behind_a_proven_entry_proves_the_same_key() {
    for behind in [Prover::Relays(CLUSTER), Prover::Holds(ANOTHER_CLUSTER)] {
        let provers =
            Provers::on_clouds_route(&[Prover::Holds(CLUSTER), Prover::Holds(CLUSTER), behind]);
        let routes = provers.routes();
        let [entry, sound, fake] = routes.as_slice() else {
            unreachable!("three routes")
        };
        let client = provers
            .dial(vec![entry.clone()], None)
            .await
            .unwrap()
            .with_routes(crate::cluster::Routes::from_cloud(routes.clone(), false));
        let describe = async |route: &Connection| {
            client
                .call_shared::<ployz_core::op::DescribeContract>(
                    ployz_core::DescribeContractRequest {},
                    Call::once().to(&ployz_core::MachineTarget::from(
                        route.machine_id().unwrap(),
                    )),
                )
                .await
        };
        describe(sound).await.unwrap();
        assert!(matches!(
            describe(fake).await,
            Err(ConnectError::ClusterUnproven { .. })
        ));
    }
}

/// With nothing pinned, any Cluster's Server proves itself. Naming another Cluster after that
/// must not get this Device's signature for it.
#[tokio::test]
async fn a_server_that_proved_one_cluster_gets_nothing_signed_for_another() {
    let provers = Provers::on_clouds_route(&[Prover::Switches(ANOTHER_CLUSTER, CLUSTER)]);
    let mut client = provers.dial(provers.routes(), None).await.unwrap();
    assert!(matches!(
        client.confirm_entry().await,
        Err(ConnectError::ClusterUnproven {
            why: Unproven::NamedAnother,
            ..
        })
    ));
    assert!(client.to_sign_for(sealing_key(CLUSTER)).is_err());
    assert!(client.to_sign_for(sealing_key(ANOTHER_CLUSTER)).is_ok());
}

/// `sealings` with each entry's daemon release in its Machine record, as `versions` names it.
fn cluster_entries_versioned(
    sealings: Vec<Option<ployz_core::Sealing>>,
    silent: Vec<usize>,
    versions: Vec<(usize, &'static str)>,
) -> Arc<ClusterConnector> {
    let (connector, _) = cluster_entries_silent(sealings, silent);
    Arc::new(ClusterConnector {
        versions,
        ..Arc::into_inner(connector).unwrap()
    })
}

#[tokio::test(start_paused = true)]
async fn an_entry_whose_daemon_predates_the_sealing_key_says_to_upgrade_it() {
    let connector = cluster_entries_versioned(vec![None], Vec::new(), vec![(0, "0.3.2")]);
    let error =
        connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, false))
            .await
            .err()
            .expect("an entry that can't show its Cluster is left");
    let ConnectError::AllFailed {
        last: Some(ref last),
        ..
    } = error
    else {
        panic!("{error}");
    };
    assert!(
        matches!(**last, ConnectError::PredatesSealing { ref version, .. } if version.to_string() == "0.3.2"),
        "{last}"
    );
    let text = error_chain::row(&error);
    assert!(
        text.contains("runs Ployz 0.3.2") && text.contains("Upgrade it to 0.3.3 or later"),
        "{text}"
    );
    // Allowed, it is still used as before.
    connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, true))
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_entry_holding_no_key_on_a_current_daemon_is_not_told_to_upgrade() {
    for versions in [vec![(0, "0.3.15")], vec![(0, "fixture")], Vec::new()] {
        let connector = cluster_entries_versioned(vec![None], Vec::new(), versions);
        let refused = connect_selected_expecting(
            connector.selected(),
            connector.clone(),
            expecting(7, false),
        )
        .await;
        assert!(
            matches!(refused, Err(ConnectError::AllFailed { last: Some(ref last), .. })
            if matches!(**last, ConnectError::ClusterUnverified { .. }))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_server_that_needs_an_upgrade_outlasts_a_failure_tried_after_it() {
    // The old Server refuses first; the one after it confirms and never answers Inspect.
    let connector = cluster_entries_versioned(vec![None, held(7)], vec![1], vec![(0, "0.3.2")]);
    let error =
        connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, false))
            .await
            .err()
            .expect("neither entry can be used");
    let ConnectError::AllFailed {
        last: Some(ref last),
        reached,
        ..
    } = error
    else {
        panic!("{error}");
    };
    assert!(reached);
    assert!(last.needs_upgrade(), "{last}");
    assert!(error_chain::row(&error).contains("runs Ployz 0.3.2"));
}

#[tokio::test(start_paused = true)]
async fn an_entry_holding_no_key_is_left_unless_the_dial_allows_it() {
    for sealing in [Some(ployz_core::Sealing::NeedsAccess), None] {
        let (connector, _) = cluster_entries(vec![sealing]);
        let refused = connect_selected_expecting(
            connector.selected(),
            connector.clone(),
            expecting(7, false),
        )
        .await;
        assert!(
            matches!(refused, Err(ConnectError::AllFailed { last: Some(ref last), .. })
            if matches!(**last, ConnectError::ClusterUnverified { .. }))
        );
        let client =
            connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, true))
                .await
                .unwrap();
        assert_eq!(
            client.cluster(),
            Some(&ClusterCheck {
                verified: false,
                foreign: Vec::new()
            })
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_cluster_that_lost_its_key_is_still_told_by_it() {
    let awaiting = Some(ployz_core::Sealing::AwaitsRecovery {
        public_key: ployz_core::SealingPublicKey::from_bytes([7; 32]),
    });
    let (connector, _) = cluster_entries(vec![awaiting]);
    let client =
        connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, false))
            .await
            .unwrap();
    assert!(client.cluster().is_some_and(|check| check.verified));
}

#[tokio::test(start_paused = true)]
async fn a_dial_expecting_nothing_checks_nothing() {
    let (connector, _) = cluster_entries(vec![held(9)]);
    let client = connect_selected_with(connector.selected(), connector.clone())
        .await
        .unwrap();
    assert_eq!(client.cluster(), None);
}

#[tokio::test(start_paused = true)]
async fn an_entry_that_never_answers_the_cluster_check_fails_the_dial() {
    let (connector, _) = cluster_entries_silent(vec![held(7)], vec![0]);
    let refused =
        connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, false))
            .await;
    let Err(ConnectError::AllFailed {
        last: Some(last), ..
    }) = refused
    else {
        panic!("an entry that never answers must not be connected");
    };
    assert!(matches!(*last, ConnectError::EntryNotReady));
}

#[tokio::test(start_paused = true)]
async fn an_entry_that_never_answers_the_cluster_check_is_left_for_one_that_does() {
    let (connector, _) = cluster_entries_silent(vec![held(7), held(7)], vec![0]);
    let client =
        connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, false))
            .await
            .unwrap();
    let answering = connector.entries.get(1).map(|(entry, _, _)| entry);
    assert_eq!(Some(client.connection()), answering);
}

#[tokio::test(start_paused = true)]
async fn a_confirmation_telling_its_key_settles_the_check_without_inspect() {
    let (connector, ids) = cluster_entries_confirming(vec![held(9), held(7)]);
    let client =
        connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, false))
            .await
            .unwrap();
    let own = connector.entries.get(1).map(|(entry, _, _)| entry);
    assert_eq!(Some(client.connection()), own);
    assert_eq!(
        client.cluster(),
        Some(&ClusterCheck {
            verified: true,
            foreign: ids.first().copied().into_iter().collect()
        })
    );
}

#[tokio::test(start_paused = true)]
async fn a_confirmation_telling_another_key_fails_without_inspect() {
    let (connector, ids) = cluster_entries_confirming(vec![held(9)]);
    let refused =
        connect_selected_expecting(connector.selected(), connector.clone(), expecting(7, false))
            .await;
    let Err(ConnectError::AllFailed {
        last: Some(last), ..
    }) = refused
    else {
        panic!("a foreign Cluster must not be connected");
    };
    assert!(
        matches!(*last, ConnectError::ClusterMismatch { machine_id } if Some(&machine_id) == ids.first())
    );
}

#[derive(Clone, Copy, Debug)]
struct OldFlags {
    unanswered: bool,
    local: bool,
    budget_expired: bool,
    session_closed: bool,
}

impl OldFlags {
    fn producible(self) -> bool {
        !self.session_closed || self.local
    }

    fn transport(self, code: tonic::Code) -> TransportError {
        TransportError {
            unanswered: self.unanswered,
            origin: if self.session_closed {
                Origin::SessionClosed
            } else if self.local {
                Origin::Local
            } else {
                Origin::Remote
            },
            budget_expired: self.budget_expired,
            ..TransportError::from(tonic::Status::new(code, "call failed"))
        }
    }

    fn unreplied(self) -> bool {
        self.unanswered || self.budget_expired
    }

    fn facts(self, code: tonic::Code) -> Facts {
        Facts {
            retry: match rpc_error_code(code).retry() {
                ployz_core::Retry::Never if self.unanswered => ployz_core::Retry::AfterRestart,
                retry @ (ployz_core::Retry::Now
                | ployz_core::Retry::AfterRestart
                | ployz_core::Retry::Never) => retry,
            },
            unreachable: code == tonic::Code::Unavailable,
            unreached: self.local || self.budget_expired,
            target_unanswered: self.budget_expired,
            target_replied: !self.session_closed && !self.unreplied(),
            unreplied: self.unreplied(),
            target_unreached: false,
        }
    }
}

#[test]
fn a_transport_errors_facts_match_the_flags_they_replaced() {
    let mut checked = 0;
    for bits in 0..16_u8 {
        let flag = |bit: u8| bits & (1 << bit) != 0;
        let flags = OldFlags {
            unanswered: flag(0),
            local: flag(1),
            budget_expired: flag(2),
            session_closed: flag(3),
        };
        if !flags.producible() {
            continue;
        }
        for code in [
            tonic::Code::Unavailable,
            tonic::Code::Cancelled,
            tonic::Code::InvalidArgument,
            tonic::Code::Unimplemented,
            tonic::Code::DeadlineExceeded,
        ] {
            let error = ConnectError::Rpc(flags.transport(code));
            assert_eq!(error.facts(), flags.facts(code), "{flags:?} {code:?}");
            checked += 1;
        }
    }
    assert!(checked > 50, "{checked}");
}

#[test]
fn every_other_connect_error_keeps_its_facts() {
    use ployz_core::Retry::{AfterRestart, Never, Now};
    use std::os::unix::process::ExitStatusExt as _;
    let ssh = |failure| ConnectError::SshProbe {
        target: crate::shown::Shown::placeholder("host"),
        status: std::process::ExitStatus::from_raw(255 << 8),
        failure,
    };
    let all_failed = |reached| ConnectError::AllFailed {
        selection: ConnectionSource::Direct,
        attempts: 2,
        server: None,
        relayed: false,
        retry: Now,
        reached,
        last: None,
    };
    for (error, retry, unreachable, unreached) in [
        (ConnectError::Attempt("x".into()), Now, true, true),
        (ConnectError::Exhausted("x".into()), Now, true, true),
        (
            ConnectError::Io(io::ErrorKind::ConnectionRefused.into()),
            Now,
            true,
            true,
        ),
        (
            ConnectError::Io(io::ErrorKind::InvalidData.into()),
            Never,
            true,
            true,
        ),
        (ssh(SshFailure::Network), Now, false, true),
        (ssh(SshFailure::Auth), Never, false, true),
        (ConnectError::EntryNotReady, AfterRestart, true, true),
        (ConnectError::ListedUnanswered, AfterRestart, true, true),
        (all_failed(false), Now, true, true),
        (all_failed(true), Now, true, false),
        (ConnectError::SshClientMissing, Never, false, true),
        (
            ConnectError::ProxyUnsupported(crate::shown::Shown::placeholder("x")),
            Never,
            false,
            true,
        ),
        (
            ConnectError::UnsupportedNetwork("x".into()),
            Never,
            false,
            true,
        ),
        (ConnectError::ClientRefused, Never, false, false),
        (ConnectError::ClientCleared, Never, false, false),
        (ConnectError::OlderMachine, Never, false, false),
        (ConnectError::TunnelNeedsFull, Never, false, false),
        (ConnectError::MissingMachineDetails, Never, false, false),
        (
            ConnectError::Remote(RpcError::internal("x")),
            Never,
            false,
            false,
        ),
    ] {
        // Only a dial that failed before the call went out says the target never got it.
        let dial = matches!(
            error,
            ConnectError::Io(_) | ConnectError::EntryNotReady | ConnectError::ListedUnanswered
        );
        assert_eq!(
            error.facts(),
            Facts {
                retry,
                unreachable,
                unreached,
                target_unanswered: false,
                target_replied: false,
                unreplied: false,
                target_unreached: dial,
            },
            "{error:?}"
        );
    }
}

#[test]
fn an_enforcement_refusal_is_read_by_its_code_and_capability_whatever_else_it_carries() {
    let build = ployz_core::BUILD_CAPABILITY;
    let refusal = |code: &str, details: Value| {
        RpcError::new(RpcErrorCode::from(code), "refused").with_details(details)
    };
    let forbidden = ployz_core::FORBIDDEN_CODE;
    let cases = [
        (
            "the daemon's refusal",
            refusal(forbidden, json!({"capability": build})),
            true,
        ),
        (
            "extra and odd fields",
            refusal(
                forbidden,
                json!({"capability": build, "reason": 7, "next": ["a"], "target": null}),
            ),
            true,
        ),
        (
            "with the hints a daemon sends",
            refusal(
                forbidden,
                json!({"capability": build, "next": "ployz deploy from an approved device"}),
            ),
            true,
        ),
        (
            "another capability",
            refusal(
                forbidden,
                json!({"capability": ployz_core::MINT_BUILD_GRANT_CAPABILITY}),
            ),
            false,
        ),
        (
            "a target beside it",
            refusal(forbidden, json!({"capability": build, "target": "beta"})),
            true,
        ),
        (
            "a capability that is not text",
            refusal(forbidden, json!({"capability": 4})),
            false,
        ),
        (
            "no capability",
            refusal(forbidden, json!({"next": "x"})),
            false,
        ),
        ("null details", refusal(forbidden, Value::Null), false),
        (
            "details that are text",
            refusal(forbidden, json!(build)),
            false,
        ),
        (
            "details that are a list",
            refusal(forbidden, json!([build])),
            false,
        ),
        (
            "unsupported",
            refusal(
                "unsupported",
                json!({"capability": build, "target": "beta"}),
            ),
            false,
        ),
        (
            "unavailable",
            refusal("unavailable", json!({"capability": build})),
            false,
        ),
        (
            "approval required",
            refusal(
                ployz_core::APPROVAL_REQUIRED_CODE,
                json!({"capability": build}),
            ),
            false,
        ),
    ];
    for (name, error, expected) in cases {
        assert_eq!(refused_by_enforcement(&error, build), expected, "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn dials_past_a_servers_session_limit_wait_instead_of_opening_their_own_login() {
    let dir = tempfile::tempdir().unwrap();
    let control = dir.path().join("ployz_ssh_%C.sock");
    let destination = SshDestination::parse("root@203.0.113.7").unwrap();
    let locks = move || ssh_sessions::SessionLocks::beside(&control, &destination).unwrap();
    let mut held = Vec::new();
    for _ in 0..ssh_sessions::SESSIONS {
        held.push(locks().session().await.unwrap());
    }
    let next = tokio::spawn(async move { locks().session().await });
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!next.is_finished(), "a dial past the limit took a session");
    held.pop();
    assert!(next.await.unwrap().is_ok());
}
