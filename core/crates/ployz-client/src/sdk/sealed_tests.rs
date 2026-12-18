use super::*;
use crate::connect::test_support::{LOG_ROUTES, rpc_routes};
use crate::global_fixtures::{machine, running_on};
use crate::sdk::SessionInner;
use ployz_core::{
    ContainerDetails, LogOrigin, OpaquePayload, RpcRequestBody, RpcResponse, ServiceId, ServiceName,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

/// One log stream the fake Machine serves, fed by the test.
struct Frames(mpsc::Sender<Result<OpaquePayload, tonic::Status>>);

impl Frames {
    async fn line(&self, timestamp: i64, text: &str) {
        self.send(frame(timestamp, LogBody::Stdout(text.as_bytes().to_vec())))
            .await;
    }

    async fn send(&self, payload: OpaquePayload) {
        self.0.send(Ok(payload)).await.unwrap();
    }
}

const VALUE: &str = "73519086427351908642";

/// What the fake Store answers each names read with: the names, None for Every, or a failure.
type Answer = Arc<std::sync::Mutex<Result<Option<BTreeSet<String>>, ()>>>;

struct Fake {
    session: Session,
    names: SealedNames,
    answer: Answer,
    /// How many env reads still fail before the Machine answers them.
    env_failures: Arc<std::sync::atomic::AtomicUsize>,
    _server: tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
}

/// One Machine whose Container holds `TOKEN=env`, or whose env cannot be read when `env` is
/// None, serving its `STREAMS` log streams in order, and a feed answering every names read from
/// `answer`.
async fn fake<const STREAMS: usize>(env: Option<&str>) -> (Fake, [Frames; STREAMS]) {
    let mut receivers = std::collections::VecDeque::new();
    let senders = std::array::from_fn(|_| {
        let (sender, receiver) = mpsc::channel(8);
        receivers.push_back(receiver);
        Frames(sender)
    });
    let receivers = Arc::new(std::sync::Mutex::new(receivers));
    let container = running_on(&machine('a', "one"), '1');
    let env = env.map(|value| BTreeMap::from([("TOKEN".to_owned(), value.to_owned())]));
    let env_failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let failing = Arc::clone(&env_failures);
    let (mut client, server) = rpc_routes(
        move |rpc: tonic::Request<OpaquePayload>| {
            let container = container.clone();
            let failed = failing
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok();
            let env = env.clone().filter(|_| !failed);
            async move {
                #[expect(
                    clippy::wildcard_enum_match_arm,
                    reason = "the fixture answers only the env read"
                )]
                match rpc.into_inner().decode_request().unwrap().body {
                    RpcRequestBody::InspectContainer(_) => {
                        let Some(environment) = env else {
                            return Err(tonic::Status::unavailable("the Machine did not answer"));
                        };
                        Ok(tonic::Response::new(
                            RpcResponse::from(ContainerDetails {
                                container,
                                environment: Some(environment),
                                image_id: None,
                                last_check: None,
                                run: None,
                                last_exit_code: None,
                                leaving: false,
                            })
                            .encode()
                            .unwrap(),
                        ))
                    }
                    body => panic!("unexpected request {body:?}"),
                }
            }
        },
        LOG_ROUTES,
        move |_| {
            let receiver = receivers.lock().unwrap().pop_front().unwrap();
            async move { Ok(tonic::Response::new(ReceiverStream::new(receiver))) }
        },
    )
    .await;
    client.enter_at(machine_id());
    let session = Session {
        inner: Arc::new(SessionInner {
            client: std::sync::Mutex::new(Some(client)),
            cancel: CancellationToken::new(),
        }),
    };
    let names = SealedNames::new();
    let answer: Answer = Arc::new(std::sync::Mutex::new(Ok(Some(BTreeSet::new()))));
    let feed = names.clone();
    let answered = Arc::clone(&answer);
    tokio::spawn(async move {
        loop {
            feed.wanted().await;
            let read = feed.begin();
            match answered.lock().unwrap().clone() {
                Ok(names) => read.done(names),
                Err(()) => drop(read),
            }
        }
    });
    let fake = Fake {
        session,
        names,
        answer,
        env_failures,
        _server: server,
    };
    (fake, senders)
}

fn sealed(name: &str) -> Option<BTreeSet<String>> {
    Some(BTreeSet::from([name.to_owned()]))
}

fn container_id() -> ContainerId {
    ContainerId::parse("1".repeat(64)).unwrap()
}

fn machine_id() -> MachineId {
    MachineId::parse("a".repeat(32)).unwrap()
}

fn frame(timestamp: i64, body: LogBody) -> OpaquePayload {
    LogEntry {
        metadata: LogMetadata {
            origin: LogOrigin::Service {
                service_id: ServiceId::parse("1".repeat(32)).unwrap(),
                service_name: ServiceName::parse("api").unwrap(),
                container_id: container_id(),
                hook: None,
            },
            machine_id: machine_id(),
            machine_name: machine('a', "one").name,
        },
        timestamp_unix_nanos: timestamp,
        body,
    }
    .encode()
    .unwrap()
}

async fn live(fake: &Fake) -> ScrubbedLogStream {
    fake.session
        .scrubbed_logs(
            ContainerLogInput {
                machine_id: machine_id(),
                container_id: container_id(),
                tail: 100,
                follow: true,
                since_unix_seconds: None,
            },
            &fake.names,
        )
        .await
        .unwrap()
}

async fn shown(reader: &ScrubbedLogStream) -> String {
    let mut lines = String::new();
    while let Some(record) = reader.next().await.unwrap() {
        lines.push_str(&record.message);
    }
    lines
}

/// The next record's message, which the test expects to arrive.
async fn next(reader: &ScrubbedLogStream) -> String {
    reader.next().await.unwrap().unwrap().message
}

#[tokio::test(start_paused = true)]
async fn a_name_sealed_mid_stream_is_scrubbed_from_then_on() {
    let (fake, [frames]) = fake(Some(VALUE)).await;
    let reader = live(&fake).await;
    frames.line(1, &format!("before {VALUE}\n")).await;
    assert_eq!(next(&reader).await, format!("before {VALUE}\n"));

    *fake.answer.lock().unwrap() = Ok(sealed("TOKEN"));
    fake.names.begin().done(sealed("TOKEN"));
    frames.line(2, &format!("after {VALUE}\n")).await;
    drop(frames);

    assert_eq!(shown(&reader).await, "after [secret TOKEN]\n");
}

#[tokio::test(start_paused = true)]
async fn a_value_split_across_frames_is_scrubbed() {
    let (fake, [first, second]) = fake(Some(VALUE)).await;
    *fake.answer.lock().unwrap() = Ok(sealed("TOKEN"));
    let (head, tail) = VALUE.split_at(10);

    let reader = live(&fake).await;
    first.line(1, &format!("pass {head}")).await;
    first.line(2, &format!("{tail} ok\n")).await;
    first.line(3, &format!("key={head}")).await;
    drop(first);
    let before = shown(&reader).await;

    let reopened = live(&fake).await;
    second.line(3, &format!("key={head}")).await;
    second.line(4, &format!("{tail}\n")).await;
    drop(second);
    let after = shown(&reopened).await;

    let joined = before + &after;
    assert_eq!(
        joined,
        "pass [secret TOKEN] ok\nkey=[secret TOKEN]key=[secret TOKEN]\n"
    );
    assert!(
        !joined.bytes().any(|byte| byte.is_ascii_digit()),
        "{joined}"
    );
}

#[tokio::test(start_paused = true)]
async fn lines_show_with_every_env_value_masked_until_a_names_read_lands() {
    let (fake, [frames]) = fake(Some(VALUE)).await;
    *fake.answer.lock().unwrap() = Err(());
    let reader = live(&fake).await;
    frames.line(1, &format!("live {VALUE}\n")).await;
    assert_eq!(next(&reader).await, "live [secret TOKEN]\n");

    *fake.answer.lock().unwrap() = Ok(Some(BTreeSet::new()));
    fake.names.begin().done(Some(BTreeSet::new()));
    frames.line(2, &format!("plain {VALUE}\n")).await;
    drop(frames);
    assert_eq!(shown(&reader).await, format!("plain {VALUE}\n"));
}

#[tokio::test(start_paused = true)]
async fn a_failed_names_read_keeps_the_names_already_read() {
    let (fake, [frames]) = fake(Some(VALUE)).await;
    *fake.answer.lock().unwrap() = Ok(sealed("TOKEN"));
    let reader = live(&fake).await;
    frames.line(1, &format!("before {VALUE}\n")).await;
    assert_eq!(next(&reader).await, "before [secret TOKEN]\n");

    *fake.answer.lock().unwrap() = Err(());
    drop(fake.names.begin());
    frames.line(2, &format!("after {VALUE}\n")).await;
    drop(frames);
    assert_eq!(shown(&reader).await, "after [secret TOKEN]\n");
}

#[tokio::test(start_paused = true)]
async fn an_env_read_that_failed_is_asked_again_once_the_stream_opens() {
    let (fake, [frames]) = fake(Some(VALUE)).await;
    *fake.answer.lock().unwrap() = Ok(sealed("TOKEN"));
    fake.env_failures.store(1, Ordering::SeqCst);
    let reader = live(&fake).await;
    frames.line(1, &format!("first {VALUE}\n")).await;
    drop(frames);
    assert_eq!(shown(&reader).await, "first [secret TOKEN]\n");
}

#[tokio::test(start_paused = true)]
async fn lines_show_when_the_env_cannot_be_read() {
    let (fake, [frames]) = fake(None).await;
    *fake.answer.lock().unwrap() = Ok(sealed("TOKEN"));
    let reader = live(&fake).await;
    frames.line(1, "listening on :80\n").await;
    drop(frames);
    assert_eq!(shown(&reader).await, "listening on :80\n");
}

#[tokio::test(start_paused = true)]
async fn close_ends_every_names_wait() {
    let names = SealedNames::new();
    let pending = tokio::spawn({
        let names = names.clone();
        async move { names.wanted().await }
    });
    tokio::task::yield_now().await;
    names.close();
    tokio::time::timeout(std::time::Duration::from_secs(1), pending)
        .await
        .expect("a pending wait resolves on close")
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), names.wanted())
        .await
        .expect("a later wait resolves at once");
}

#[test]
fn names_say_which_env_values_are_sealed() {
    let env = || {
        [
            ("TOKEN", "first-secret-value"),
            ("MODE", "second-plain-value"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
    };
    let text = "first-secret-value second-plain-value";
    let scrubbed =
        |names: &Names| SealedForms::compile(&values_under(env(), names)).scrub(text, &mut 0);
    let only = Names::Only(BTreeSet::from(["TOKEN".to_owned()]));
    assert_eq!(scrubbed(&only), "[secret TOKEN] second-plain-value");
    assert_eq!(scrubbed(&Names::held(None)), "[secret TOKEN] [secret MODE]");
    assert_eq!(scrubbed(&Names::held(Some(&BTreeSet::new()))), text);
    assert_eq!(scrubbed(&Names::Unread), "[secret TOKEN] [secret MODE]");
}
