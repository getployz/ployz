//! What every coverage case is answered, word for word, as each kind of caller and in each
//! state a Machine admits from.
//!
//! The refusal's order, text, code and details are what a CLI, Cloud and an older daemon read,
//! so a change to how the Machine API admits a call shows up here as a diff to review.
//! `PLOYZ_BLESS=1` rewrites `admission_golden.txt`.

use std::fmt::Write as _;
use std::sync::Arc;

use ployz_core::authority::coverage::CASES;
use ployz_core::{MachineRpcClient, OpaquePayload, RpcResponse, RpcResponseBody, status_details};
use tonic::{Request, Status, transport::Channel};

use super::{Enforcing, Sample, refusal_in, sample};
use crate::machine_api::{MachineApi, test_socket};

const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/machine_api/admission_golden.txt"
);

/// A caller as the Machine API sees it: what it connects over and which marks it carries.
#[derive(Clone, Copy)]
struct Caller {
    name: &'static str,
    local_socket: bool,
    scope_header: Option<&'static str>,
    cloud_routed_header: bool,
}

const OPERATOR: Option<&str> = Some(ployz_core::OPERATOR_SCOPE_HEADER);

const fn caller(
    name: &'static str,
    local_socket: bool,
    scope_header: Option<&'static str>,
    routed: bool,
) -> Caller {
    Caller {
        name,
        local_socket,
        scope_header,
        cloud_routed_header: routed,
    }
}

const CALLERS: &[Caller] = &[
    caller("mesh", false, None, false),
    caller("mesh with operator header", false, OPERATOR, false),
    caller("mesh with cloud-routed header", false, None, true),
    caller("local socket", true, None, false),
    caller("local socket with operator header", true, OPERATOR, false),
    caller(
        "local socket with read-only header",
        true,
        Some(ployz_core::READ_ONLY_SCOPE_HEADER),
        false,
    ),
];

#[derive(Clone, Copy)]
enum State {
    Participating,
    Resetting,
    Busy,
}

impl State {
    const ALL: [Self; 3] = [Self::Participating, Self::Resetting, Self::Busy];

    fn name(self) -> &'static str {
        match self {
            Self::Participating => "participating",
            Self::Resetting => "resetting",
            Self::Busy => "busy with a mutation",
        }
    }
}

const SETUPS_AT_ONCE: usize = 4;

/// Every case sent as `caller` to a fresh Machine in `state`, one line each.
async fn answers(caller: Caller, state: State) -> String {
    let setups = Arc::new(tokio::sync::Semaphore::new(SETUPS_AT_ONCE));
    let runs: Vec<_> = CASES
        .iter()
        .map(|case| tokio::spawn(one(case, caller, state, Arc::clone(&setups))))
        .collect();
    let mut text = format!("## {} / {}\n", state.name(), caller.name);
    for (case, run) in CASES.iter().zip(runs) {
        writeln!(
            text,
            "{} | {} => {}",
            case.capability,
            case.branch,
            run.await.unwrap()
        )
        .unwrap();
    }
    text
}

async fn one(
    case: &'static ployz_core::authority::coverage::Case,
    caller: Caller,
    state: State,
    setups: Arc<tokio::sync::Semaphore>,
) -> String {
    let setup = setups.acquire_owned().await.unwrap();
    let machine = Enforcing::new().await;
    let sample = sample(case, &machine).await;
    drop(setup);
    let answer = match &sample {
        Sample::Elsewhere => "proven in a unit test".to_owned(),
        Sample::Unparsed(error) => panic!("{error}"),
        Sample::Unary(..) | Sample::Exec | Sample::Build => {
            send_in(&machine, &sample, caller, state).await
        }
    };
    machine.remove();
    answer
}

async fn send_in(machine: &Enforcing, sample: &Sample, caller: Caller, state: State) -> String {
    let release = Arc::new(tokio::sync::Notify::new());
    let held = match state {
        State::Participating => None,
        State::Resetting => {
            machine
                .store
                .mutate(|store| store.begin_reset().unwrap())
                .await
                .unwrap();
            None
        }
        State::Busy => {
            let started = Arc::new(tokio::sync::Notify::new());
            let local = machine.service.local();
            let hold = tokio::spawn({
                let (started, release) = (Arc::clone(&started), Arc::clone(&release));
                async move { local.hold_mutation_for_test(started, release).await }
            });
            started.notified().await;
            Some(hold)
        }
    };
    let (channel, server) = connect(machine, caller).await;
    // real-wait: a call queued behind the held mutation never answers until it is released; the
    // wait is long enough that a loaded runner still answers a call refused before the turn
    let answer = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        call(channel, sample, caller),
    )
    .await
    .map_or_else(
        |_| "waits for the turn".to_owned(),
        |answer| normalize(&answer),
    );
    if let Some(hold) = held {
        release.notify_one();
        let _ = hold.await;
    }
    if let Some(server) = server {
        server.abort();
    }
    answer
}

type Server = tokio::task::JoinHandle<Result<(), tonic::transport::Error>>;

async fn connect(machine: &Enforcing, caller: Caller) -> (Channel, Option<Server>) {
    if !caller.local_socket {
        let channel = tonic::transport::Endpoint::from_shared(machine.address.clone())
            .unwrap()
            .user_agent(ployz_core::CLIENT_USER_AGENT)
            .unwrap()
            .connect()
            .await
            .unwrap();
        return (channel, None);
    }
    let socket = test_socket::socket_in(&machine.data_dir);
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let api = MachineApi::from_local(machine.service.clone());
    let server = tokio::spawn(tonic::transport::Server::builder().serve_with_incoming(
        api,
        tokio_stream::wrappers::UnixListenerStream::new(listener),
    ));
    (test_socket::channel_to(&socket).await, Some(server))
}

fn marked<T>(mut request: Request<T>, caller: Caller) -> Request<T> {
    let mark = tonic::metadata::MetadataValue::from_static("1");
    if let Some(header) = caller.scope_header {
        request.metadata_mut().insert(header, mark.clone());
    }
    if caller.cloud_routed_header {
        request
            .metadata_mut()
            .insert(ployz_core::CLOUD_ROUTED_HEADER, mark);
    }
    request
}

async fn call(channel: Channel, sample: &Sample, caller: Caller) -> String {
    match sample {
        Sample::Unary(path, request) => {
            let mut grpc = tonic::client::Grpc::new(channel);
            grpc.ready().await.unwrap();
            let call = marked(Request::new(request.encode().unwrap()), caller);
            describe(super::answer_on(&mut grpc, call, path).await)
        }
        Sample::Exec | Sample::Build => {
            let mut client = MachineRpcClient::new(channel);
            let input = marked(
                Request::new(tokio_stream::iter([OpaquePayload::new(b"{}".to_vec())])),
                caller,
            );
            let opened = if matches!(sample, Sample::Exec) {
                client.exec(input).await.map(|_| ())
            } else {
                match client.build(input).await {
                    Ok(reply) => reply.into_inner().message().await.map(|_| ()),
                    Err(status) => Err(status),
                }
            };
            opened.map_or_else(|status| describe(Err(status)), |()| "served".to_owned())
        }
        Sample::Elsewhere | Sample::Unparsed(_) => unreachable!("never sent"),
    }
}

fn describe(result: Result<RpcResponse, Status>) -> String {
    let response = match result {
        Ok(response) => response,
        Err(status) => {
            let details = status_details(status.details()).map(|details| details.to_string());
            return format!(
                "status {:?}: {} {}",
                status.code(),
                status.message(),
                details.unwrap_or_default()
            );
        }
    };
    if let RpcResponseBody::Error(error) = &response.body {
        return format!(
            "error {:?}: {} {}",
            error.code, error.message, error.details
        );
    }
    match refusal_in(&serde_json::to_value(&response).unwrap()) {
        Some(refusal) => format!("refused {refusal}"),
        None => "served".to_owned(),
    }
}

/// Ids and paths differ per run, and the Docker daemon's and the transport's own error words
/// per runner; the words Ployz writes around them don't.
fn normalize(text: &str) -> String {
    use std::sync::LazyLock;
    static VARIABLE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|[0-9a-f]{16,}|[A-Za-z0-9+/]{43}=|127\.0\.0\.1:[0-9]+|/tmp/ployzd-[^\s\x22]*",
        )
        .unwrap()
    });
    // The Docker daemon words its own failure by version and image store, not Ployz.
    static DOCKER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"Error response from daemon: .*( null)$").unwrap());
    // How a refused connection reads differs by host too.
    static TRANSPORT: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(digest: ).*( null)$").unwrap());
    let text = VARIABLE.replace_all(text, "<id>");
    let text = DOCKER.replace_all(&text, "Error response from daemon: <docker's words>$1");
    TRANSPORT
        .replace_all(&text, "$1<transport's words>$2")
        .into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_case_is_answered_as_it_was_by_every_caller_in_every_state() {
    let mut text = String::new();
    for state in State::ALL {
        for caller in CALLERS {
            text.push_str(&answers(*caller, state).await);
        }
    }
    if std::env::var_os("PLOYZ_BLESS").is_some() {
        std::fs::write(GOLDEN, &text).unwrap();
        return;
    }
    let golden = std::fs::read_to_string(GOLDEN).unwrap();
    let changed: Vec<String> = golden
        .lines()
        .zip(text.lines())
        .filter(|(was, now)| was != now)
        .map(|(was, now)| format!("- {was}\n+ {now}"))
        .collect();
    assert!(
        golden == text,
        "an admission answer changed; rerun with PLOYZ_BLESS=1 and review {GOLDEN}\n{}",
        changed.join("\n")
    );
}

#[test]
fn a_docker_daemons_own_words_normalize_alike() {
    let pulled = |words: &str| {
        normalize(&format!(
            "error Unavailable: peer image pull failed: Error response from daemon: {words} null"
        ))
    };
    assert_eq!(
        pulled(r#"Get "http://127.0.0.1:41000/v2/": EOF"#),
        pulled(r#"failed to resolve reference "x/nginx": read: connection reset by peer"#)
    );
}
