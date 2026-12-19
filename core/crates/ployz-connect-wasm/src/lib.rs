mod error;
mod http2;

use error::Failure;
use http::{Uri, uri::PathAndQuery};
use iroh::{
    Endpoint, EndpointAddr, PublicKey, RelayMode, RelayUrl, SecretKey,
    endpoint::{Connection, presets},
};
use ployz_core::{
    CommandPath, DEFAULT_RELAY_URL, LogBody, LogEntry, MACHINE_RPC_MESSAGE_SIZE_LIMIT,
    MANAGEMENT_ALPN, MachineRpcClient, ManagementCapability, OpaquePayload, PROTOCOL_MAJOR,
    RpcError, command_path, op, separation,
};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc, task::Poll};
use tokio::sync::Notify;
use tonic::{
    client::Grpc,
    codec::{CompressionEncoding, ProstCodec, Streaming},
};
use wasm_bindgen::prelude::*;

/// hyper sends only absolute URIs; the Machine reads neither part.
const ORIGIN: &str = "http://ployz";

const CLIENT_CLOSED: u32 = 0;

/// One authenticated connection to a Machine.
#[wasm_bindgen]
pub struct Machine {
    grpc: Option<Grpc<http2::Http2>>,
    h2_ended: Option<tokio::sync::oneshot::Receiver<()>>,
    connection: Connection,
    endpoint: Endpoint,
}

/// Dial the Machine `capability` names through `relay` (`https://relay.ployz.dev` when
/// omitted), prove its client key, and check the Machine answers. A key the Machine does
/// not hold rejects with code `unauthenticated` and `details.management_client` set to
/// `refused`, `revoked` or `cleared`.
#[wasm_bindgen]
pub async fn connect(capability: String, relay: Option<String>) -> Result<Machine, JsValue> {
    let capability = ManagementCapability::parse(&capability).map_err(Failure::Capability)?;
    let relay: RelayUrl = relay
        .as_deref()
        .unwrap_or(DEFAULT_RELAY_URL)
        .parse()
        .map_err(|error| Failure::RelayUrl(Box::new(error)))?;
    let machine = PublicKey::from_bytes(capability.machine().as_bytes())
        .map_err(|_| Failure::Capability(capability_error()))?;
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .relay_mode(RelayMode::custom([relay.clone()]))
        .bind()
        .await
        .map_err(Failure::unreachable)?;
    let connection = endpoint
        .connect(
            EndpointAddr::new(machine).with_relay_url(relay),
            MANAGEMENT_ALPN,
        )
        .await
        .map_err(Failure::unreachable)?;
    match open(&connection, &capability).await {
        Ok((grpc, h2_ended)) => Ok(Machine {
            grpc: Some(grpc),
            h2_ended: Some(h2_ended),
            connection,
            endpoint,
        }),
        Err(error) => {
            let error = Failure::or_close_reason(&connection, error);
            endpoint.close().await;
            Err(error.into())
        }
    }
}

fn capability_error() -> ployz_core::ValueError {
    ployz_core::ValueError::new(
        "Management Capability",
        "[redacted]",
        "a Machine identity that is an Ed25519 public key",
    )
}

async fn open(
    connection: &Connection,
    capability: &ManagementCapability,
) -> Result<(Grpc<http2::Http2>, tokio::sync::oneshot::Receiver<()>), Failure> {
    let (mut send, receive) = connection.open_bi().await.map_err(Failure::unreachable)?;
    let key = SecretKey::from_bytes(capability.client_secret());
    let proof = waypost_readers::Protocol(separation::MANAGEMENT_PROOF)
        .proof(connection, &key)
        .map_err(Failure::unreachable)?;
    send.write_all(&proof).await.map_err(Failure::unreachable)?;
    let (service, h2_ended) = http2::handshake(tokio::io::join(receive, send))
        .await
        .map_err(Failure::unreachable)?;
    let origin = Uri::from_static(ORIGIN);
    admitted(&service, &origin).await?;
    Ok((grpc(service, origin), h2_ended))
}

fn grpc<S>(service: S, origin: Uri) -> Grpc<S> {
    Grpc::with_origin(service, origin)
        .accept_compressed(CompressionEncoding::Gzip)
        .max_decoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT)
        .max_encoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT)
}

/// The Machine refuses a key right after the handshake, which shows only once the client reads.
async fn admitted(service: &http2::Http2, origin: &Uri) -> Result<(), Failure> {
    let probe = envelope("describe_contract", Value::Object(serde_json::Map::new()))?;
    let answer = MachineRpcClient::with_origin(service.clone(), origin.clone())
        .max_decoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT)
        .describe_contract(probe)
        .await?
        .into_inner();
    answer_payload(&answer).map(drop)
}

// Each method takes what it needs before its first await and returns a bare promise, so
// no call holds a borrow of the Machine while it waits: calls overlap, and `close` can end them.
#[wasm_bindgen]
impl Machine {
    /// Call a Machine RPC answered once, such as `describe_contract` or `list_containers`,
    /// with its request payload, and resolve to the response envelope's `payload`.
    pub fn call(&self, command: String, payload: JsValue) -> js_sys::Promise {
        let connection = self.connection.clone();
        let grpc = self.grpc();
        let request = request(&command, &payload);
        wasm_bindgen_futures::future_to_promise(async move {
            let unary = async move {
                let (mut grpc, (path, envelope)) = (grpc?, request?);
                let CommandPath::AnsweredOnce(path) = path else {
                    return Err(Failure::Streams(command));
                };
                grpc.ready().await.map_err(Failure::unreachable)?;
                let answer = grpc
                    .unary(
                        tonic::Request::new(envelope),
                        PathAndQuery::from_static(path),
                        ProstCodec::<OpaquePayload, OpaquePayload>::default(),
                    )
                    .await?
                    .into_inner();
                answer_payload(&answer)
            };
            unary
                .await
                .map_err(|error| Failure::or_close_reason(&connection, error).into())
        })
    }

    /// Open a streaming Machine RPC, such as `tail_logs` or `runtime_changes`, and resolve
    /// to its [`Stream`].
    pub fn stream(&self, command: String, payload: JsValue) -> js_sys::Promise {
        let connection = self.connection.clone();
        let grpc = self.grpc();
        let request = request(&command, &payload);
        wasm_bindgen_futures::future_to_promise(async move {
            let opened = async {
                let (mut grpc, (path, envelope)) = (grpc?, request?);
                let CommandPath::Streamed(path) = path else {
                    return Err(Failure::AnsweredOnce(command));
                };
                grpc.ready().await.map_err(Failure::unreachable)?;
                let frames = grpc
                    .server_streaming(
                        tonic::Request::new(envelope),
                        PathAndQuery::from_static(path),
                        ProstCodec::<OpaquePayload, OpaquePayload>::default(),
                    )
                    .await?
                    .into_inner();
                Ok(Stream::new(frames, FrameKind::of(path), connection.clone()))
            };
            match opened.await {
                Ok(stream) => Ok(stream.into()),
                Err(error) => Err(Failure::or_close_reason(&connection, error).into()),
            }
        })
    }

    /// Say GOAWAY once the calls in flight end, then close the connection. Calls after
    /// this reject.
    pub fn close(&mut self) -> js_sys::Promise {
        self.grpc = None;
        let ended = self.h2_ended.take();
        let connection = self.connection.clone();
        let endpoint = self.endpoint.clone();
        wasm_bindgen_futures::future_to_promise(async move {
            if let Some(ended) = ended {
                let _ended = ended.await;
            }
            connection.close(CLIENT_CLOSED.into(), b"client closed");
            endpoint.close().await;
            Ok(JsValue::UNDEFINED)
        })
    }

    fn grpc(&self) -> Result<Grpc<http2::Http2>, Failure> {
        self.grpc
            .clone()
            .ok_or_else(|| Failure::unreachable(std::io::Error::other("the connection was closed")))
    }
}

#[derive(Clone, Copy)]
enum FrameKind {
    Log,
    Json,
}

impl FrameKind {
    fn of(path: &str) -> Self {
        if path == op::TailLogs::PATH {
            Self::Log
        } else {
            Self::Json
        }
    }

    /// The frame as JavaScript, or `None` for a heartbeat.
    fn decode(self, frame: &OpaquePayload) -> Result<Option<JsValue>, Failure> {
        let value = match self {
            Self::Json => frame.decode_json().map_err(Failure::Answer)?,
            Self::Log => match log_frame(LogEntry::decode(frame).map_err(Failure::Log)?) {
                Some(value) => value,
                None => return Ok(None),
            },
        };
        Ok(Some(to_js(&value)))
    }
}

/// A log entry as JavaScript reads it, or `None` for a heartbeat.
fn log_frame(entry: LogEntry) -> Option<Value> {
    let (key, text) = match entry.body {
        LogBody::Heartbeat => return None,
        LogBody::Stdout(bytes) => ("stdout", String::from_utf8_lossy(&bytes).into_owned()),
        LogBody::Stderr(bytes) => ("stderr", String::from_utf8_lossy(&bytes).into_owned()),
        LogBody::Error(message) => ("error", message),
    };
    Some(serde_json::json!({
        "metadata": entry.metadata,
        "timestamp_unix_nanos": entry.timestamp_unix_nanos.to_string(),
        key: text,
    }))
}

/// The frames of a streaming Machine RPC.
#[wasm_bindgen]
pub struct Stream {
    frames: Rc<RefCell<Option<Streaming<OpaquePayload>>>>,
    kind: FrameKind,
    cancelled: Rc<Notify>,
    connection: Connection,
}

impl Stream {
    fn new(frames: Streaming<OpaquePayload>, kind: FrameKind, connection: Connection) -> Self {
        Self {
            frames: Rc::new(RefCell::new(Some(frames))),
            kind,
            cancelled: Rc::new(Notify::new()),
            connection,
        }
    }
}

#[wasm_bindgen]
impl Stream {
    /// The next frame, or `undefined` once the stream ended or was cancelled. A log
    /// stream's frame is `{ metadata, timestamp_unix_nanos }` with one of `stdout`,
    /// `stderr` or `error`; any other stream's is its JSON.
    pub fn next(&self) -> js_sys::Promise {
        let frames = Rc::clone(&self.frames);
        let cancelled = Rc::clone(&self.cancelled);
        let kind = self.kind;
        let connection = self.connection.clone();
        wasm_bindgen_futures::future_to_promise(async move {
            let Some(mut stream) = frames.take() else {
                return Ok(JsValue::UNDEFINED);
            };
            loop {
                let frame = {
                    let mut message = std::pin::pin!(stream.message());
                    let mut cancel = std::pin::pin!(cancelled.notified());
                    std::future::poll_fn(|cx| {
                        if cancel.as_mut().poll(cx).is_ready() {
                            return Poll::Ready(Ok(None));
                        }
                        message.as_mut().poll(cx)
                    })
                    .await
                };
                let frame = match frame {
                    Ok(Some(frame)) => frame,
                    Ok(None) => return Ok(JsValue::UNDEFINED),
                    Err(status) => {
                        return Err(Failure::or_close_reason(&connection, status.into()).into());
                    }
                };
                if let Some(value) = kind.decode(&frame)? {
                    frames.replace(Some(stream));
                    return Ok(value);
                }
            }
        })
    }

    /// End the call: a waiting [`Stream::next`] resolves to `undefined`.
    pub fn cancel(&self) {
        self.frames.take();
        self.cancelled.notify_waiters();
    }
}

fn request(command: &str, payload: &JsValue) -> Result<(CommandPath, OpaquePayload), Failure> {
    let path = command_path(command).ok_or_else(|| Failure::UnknownCommand(command.to_owned()))?;
    let payload = if payload.is_undefined() || payload.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        let text = js_sys::JSON::stringify(payload)
            .map_err(|_| Failure::Request("the payload is not JSON".into()))?;
        serde_json::from_str(&String::from(text)).map_err(|error| Failure::Request(error.into()))?
    };
    Ok((path, envelope(command, payload)?))
}

fn envelope(command: &str, payload: Value) -> Result<OpaquePayload, Failure> {
    OpaquePayload::from_json(&serde_json::json!({
        "protocol_major": PROTOCOL_MAJOR,
        "command": command,
        "payload": payload,
    }))
    .map_err(Failure::Answer)
}

fn answer_payload(answer: &OpaquePayload) -> Result<JsValue, Failure> {
    #[derive(serde::Deserialize)]
    struct Envelope {
        protocol_major: u32,
        kind: String,
        #[serde(default)]
        payload: Value,
    }
    let envelope: Envelope = answer.decode_json().map_err(Failure::Answer)?;
    if envelope.protocol_major != PROTOCOL_MAJOR {
        return Err(Failure::Answer(
            ployz_core::CodecError::UnsupportedProtocolMajor {
                requested: envelope.protocol_major,
                supported: PROTOCOL_MAJOR,
            },
        ));
    }
    if envelope.kind == "error" {
        let error: RpcError = serde_json::from_value(envelope.payload)
            .map_err(|error| Failure::Answer(ployz_core::CodecError::DecodeJson(error)))?;
        return Err(Failure::Remote(error));
    }
    Ok(to_js(&envelope.payload))
}

fn to_js(value: &Value) -> JsValue {
    js_sys::JSON::parse(&value.to_string()).unwrap_or(JsValue::NULL)
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
