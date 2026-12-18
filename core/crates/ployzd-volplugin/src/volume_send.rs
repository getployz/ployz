//! Serves a Volume's send streams on the management address, for the Machine mirroring it.
//!
//! A request names one stream with [`SendStream`]: a full send of a snapshot, an
//! incremental one between two, or the rest of an interrupted one by its ZFS resume
//! token. The body is `zfs send`'s stdout, so the mirroring Machine pipes it straight
//! into `zfs receive`. The firewall admits the port from the mesh only, and WireGuard
//! binds each mesh source address to its peer's key. Before any `zfs` call the server asks
//! [`Recipients`] whether the connection's source may read that stream.
//!
//! A stream's dataset, its snapshot's GUID and origin come from the plugin's one answer
//! ([`crate::volume_copy::SEND_POINT_ROUTE`]). The reply carries the origin of born data in
//! [`ployz_core::ORIGIN_HEADER`], and only to a pull that claims
//! [`ployz_core::VOLUME_ORIGIN_CAPABILITY`]. No byte of the stream leaves before its BEGIN
//! record proves it builds that snapshot ([`begin`]).

use std::{
    collections::BTreeMap,
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
};

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures_util::{FutureExt, StreamExt, future::Shared};
use ployz_core::{
    DockerVolumeName, MachineId, ManagementAddress, SendSource, SendStream, SetVolumeCopyRefused,
    SnapshotName,
};
use tokio::{net::TcpListener, process::Command};
use tokio_util::{io::ReaderStream, sync::CancellationToken};

pub mod begin;
pub mod protocol;

use crate::{
    dataset_layout::DatasetLayout,
    host_command::{self, Exit, Ran},
    machine_pool,
    storage::Plugin,
    volume_copy::{
        HANDOFF_ROUTE, HandoffRequest, MIRROR_PULL_ROUTE, MirrorPullRequest, MirrorSeen,
        SEND_POINT_ROUTE, SendPoint, SendPointRequest,
    },
};

/// How far one send in flight has got: the bytes sent, of what ZFS estimated.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sending {
    pub sent: u64,
    pub total: Option<u64>,
}

static SENDS: Mutex<BTreeMap<(String, IpAddr), Sending>> = Mutex::new(BTreeMap::new());

pub fn sending(name: &DockerVolumeName, peer: IpAddr) -> Option<Sending> {
    SENDS
        .lock()
        .expect("send registry is not poisoned")
        .get(&(name.to_string(), peer.to_canonical()))
        .copied()
}

struct SendProgressGuard((String, IpAddr));

impl SendProgressGuard {
    fn start(name: &DockerVolumeName, peer: IpAddr, total: Option<u64>) -> Self {
        let key = (name.to_string(), peer.to_canonical());
        SENDS
            .lock()
            .expect("send registry is not poisoned")
            .insert(key.clone(), Sending { sent: 0, total });
        Self(key)
    }

    fn add(&self, bytes: usize) {
        if let Some(sending) = SENDS
            .lock()
            .expect("send registry is not poisoned")
            .get_mut(&self.0)
        {
            sending.sent = sending.sent.saturating_add(bytes as u64);
        }
    }
}

impl Drop for SendProgressGuard {
    fn drop(&mut self) {
        SENDS
            .lock()
            .expect("send registry is not poisoned")
            .remove(&self.0);
    }
}

/// Resolves when the admitted receiver may no longer read the send.
pub type Removal = futures_util::future::BoxFuture<'static, io::ErrorKind>;

/// Who this Machine sends a Volume's streams to.
pub trait Recipients: Clone + Send + Sync + 'static {
    type Error: std::fmt::Display + Send;

    /// Return the admitted peer's Machine and its removal notice, or `None` if it may not
    /// read Volumes. An error means the membership record could not be read.
    fn admission(
        &self,
        peer: IpAddr,
    ) -> impl Future<Output = Result<Option<(MachineId, Removal)>, Self::Error>> + Send;

    /// Whether a Server of this Cluster made `stamp`.
    fn made_stamp(&self, stamp: &ployz_core::baton::StampedBaton) -> bool;
}

#[derive(Clone)]
struct Programs {
    zfs: PathBuf,
    zpool: PathBuf,
    plugin: Plugin,
}

#[derive(Clone)]
struct Sender<R> {
    programs: Programs,
    recipients: R,
}

/// Serves send streams to the peers `recipients` admits until `shutdown` fires.
///
/// # Errors
///
/// Returns the error that stopped the server.
pub async fn serve<R: Recipients>(
    listener: TcpListener,
    (zfs, zpool): (PathBuf, PathBuf),
    plugin_socket: PathBuf,
    recipients: R,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let router = Router::new().fallback(send::<R>).with_state(Sender {
        programs: Programs {
            zfs,
            zpool,
            plugin: Plugin::at(plugin_socket),
        },
        recipients,
    });
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown.cancelled_owned())
    .await
}

async fn send<R: Recipients>(
    State(sender): State<Sender<R>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    if request.uri().path() == protocol::MIRROR_PATH {
        return mirror(&sender, peer.ip(), request).await;
    }
    if request.uri().path() == protocol::HANDOFF_PATH {
        return handoff(&sender, peer.ip(), request).await;
    }
    if request.method() != axum::http::Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let programs = &sender.programs;
    if let Some(name) = protocol::bound_volume(request.uri().path()) {
        let Ok(name) = name.parse::<DockerVolumeName>() else {
            return (StatusCode::NOT_FOUND, "no such Volume").into_response();
        };
        let removed = match admit(&sender.recipients, peer.ip(), &name, None).await {
            Ok((_, removed)) => removed,
            Err(refusal) => return refusal,
        };
        return admitted_reply(removed, bound(programs, &name)).await;
    }
    let Some(stream) = SendStream::parse(request.uri().path(), request.uri().query()) else {
        return (StatusCode::NOT_FOUND, "no such send stream").into_response();
    };
    let target = match &stream.source {
        SendSource::Full { target }
        | SendSource::Incremental { target, .. }
        | SendSource::Resume { target, .. } => target,
    };
    let removed = match admit(&sender.recipients, peer.ip(), &stream.name, Some(target)).await {
        Ok((_, removed)) => removed.shared(),
        Err(refusal) => return refusal,
    };
    let capable = ployz_core::claims_capability(
        request
            .headers()
            .get_all(ployz_core::CAPABILITIES_HEADER)
            .iter()
            .filter_map(|value| value.to_str().ok()),
        ployz_core::VOLUME_ORIGIN_CAPABILITY,
    );
    tokio::select! {
        biased;
        reason = removed.clone() => disconnected(reason),
        result = send_stream(programs, &stream, target, capable, peer.ip(), removed) =>
            result.unwrap_or_else(IntoResponse::into_response),
    }
}

async fn mirror<R: Recipients>(sender: &Sender<R>, peer: IpAddr, request: Request) -> Response {
    if request.method() != axum::http::Method::POST {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let IpAddr::V6(address) = peer.to_canonical() else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Ok(body) = axum::body::to_bytes(request.into_body(), 64 * 1024).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(ask) = serde_json::from_slice::<protocol::MirrorAsk>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let removed = match admit(&sender.recipients, peer, &ask.name, None).await {
        Ok((_, removed)) => removed,
        Err(refusal) => return refusal,
    };
    let request = MirrorPullRequest {
        name: ask.name,
        slot: ask.slot,
        from: ManagementAddress(address),
        upto: ask.upto,
        stamp: ask
            .stamp
            .filter(|stamp| sender.recipients.made_stamp(stamp)),
    };
    admitted_reply(removed, async {
        let answer: Result<MirrorSeen, ployz_core::RpcError> = sender
            .programs
            .plugin
            .call(MIRROR_PULL_ROUTE, &request)
            .await;
        axum::Json(answer)
    })
    .await
}

/// A pulling Server's ask for the point this Server's cut left in its slot. The plugin
/// records the handoff to the Machine the mesh admission names before it answers, so the
/// asker's word names nothing but the Volume and the point.
async fn handoff<R: Recipients>(sender: &Sender<R>, peer: IpAddr, request: Request) -> Response {
    if request.method() != axum::http::Method::POST {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Ok(body) = axum::body::to_bytes(request.into_body(), 64 * 1024).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(ask) = serde_json::from_slice::<protocol::Handoff>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (to, removed) = match admit(&sender.recipients, peer, &ask.name, None).await {
        Ok(admitted) => admitted,
        Err(refusal) => return refusal,
    };
    let request = HandoffRequest {
        name: ask.name.clone(),
        at: ask.at,
        to,
    };
    admitted_reply(removed, async {
        let answer: Result<ployz_core::SnapshotGuid, ployz_core::RpcError> =
            sender.programs.plugin.call(HANDOFF_ROUTE, &request).await;
        // Only a refusal the plugin decided is a no. Anything else may have recorded the
        // handoff, so it says nothing, and the asker asks again.
        match answer {
            Ok(at) if at == ask.at => {
                axum::Json(protocol::Handoff { name: ask.name, at }).into_response()
            }
            Ok(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            Err(error) => match error
                .evidence::<SetVolumeCopyRefused>()
                .and_then(|refused| protocol::handoff_refusal(refused.reason))
            {
                Some(reason) => (StatusCode::CONFLICT, axum::Json(reason)).into_response(),
                None => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            },
        }
    })
    .await
}

async fn admitted_reply<R: IntoResponse>(
    mut removed: Removal,
    work: impl Future<Output = R>,
) -> Response {
    if let Some(reason) = removed.as_mut().now_or_never() {
        return disconnected(reason);
    }
    let reply = work.await;
    match removed.now_or_never() {
        Some(reason) => disconnected(reason),
        None => reply.into_response(),
    }
}

fn disconnected(reason: io::ErrorKind) -> Response {
    if reason == io::ErrorKind::PermissionDenied {
        StatusCode::FORBIDDEN.into_response()
    } else {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    }
}

/// The stream's reply: its origin header, then the BEGIN record and the rest of
/// `zfs send`'s stdout, or a refusal that carries no byte of it.
async fn send_stream(
    programs: &Programs,
    stream: &SendStream,
    target: &SnapshotName,
    capable: bool,
    peer: IpAddr,
    removed: Shared<Removal>,
) -> Result<Response, Refusal> {
    let point = send_point(programs, &stream.name, target).await?;
    if point.origin.is_some() && !capable {
        return Err(Refusal::Incapable(format!(
            "Volume {} carries an origin, which this Server sends only to a Server that claims {}",
            stream.name,
            ployz_core::VOLUME_ORIGIN_CAPABILITY
        )));
    }
    let args = stream_args(programs, stream, &point.dataset).await?;
    let counted = SendProgressGuard::start(&stream.name, peer, estimate(programs, &args).await?);
    #[expect(
        clippy::disallowed_methods,
        reason = "begin::READ_BOUND bounds the first record, then removal or hang-up stops the child"
    )]
    let mut child = Command::new(&programs.zfs)
        .arg("send")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| Refusal::Zfs(format!("could not run zfs send: {error}")))?;
    let mut stdout = child.stdout.take().expect("zfs send stdout is piped");
    let record = begin::read(&mut stdout, point.guid.get(), begin::READ_BOUND)
        .await
        .map_err(|error| {
            Refusal::Zfs(format!(
                "send of {}@{target} refused: {error}",
                point.dataset
            ))
        })?;
    let stop = removed.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = child.wait() => {}
            _ = stop => {}
        }
    });
    let head = futures_util::stream::once(async move {
        Ok::<_, io::Error>(axum::body::Bytes::copy_from_slice(record.bytes()))
    });
    let rest = ReaderStream::new(stdout).map(move |chunk| {
        if let Ok(bytes) = &chunk {
            counted.add(bytes.len());
        }
        chunk
    });
    let chunks = Box::pin(head.chain(rest));
    let body = Body::from_stream(futures_util::stream::try_unfold(
        (chunks, removed),
        |(mut chunks, mut removed)| async move {
            tokio::select! {
                biased;
                reason = &mut removed => Err(io::Error::from(reason)),
                chunk = chunks.next() => Ok(chunk.transpose()?.map(|bytes| (bytes, (chunks, removed)))),
            }
        },
    ));
    let mut response = body.into_response();
    if let Some(origin) = point.origin {
        response.headers_mut().insert(
            ployz_core::ORIGIN_HEADER,
            origin
                .to_string()
                .parse()
                .expect("hex is a valid header value"),
        );
    }
    Ok(response)
}

/// The plugin's answer for `target` of `name`.
async fn send_point(
    programs: &Programs,
    name: &DockerVolumeName,
    target: &SnapshotName,
) -> Result<SendPoint, Refusal> {
    programs
        .plugin
        .call(
            SEND_POINT_ROUTE,
            &SendPointRequest {
                name: name.clone(),
                target: target.clone(),
            },
        )
        .await
        .map_err(|error| match error.code {
            ployz_core::RpcErrorCode::NotFound => Refusal::Unknown(error.message),
            ployz_core::RpcErrorCode::Conflict => Refusal::Refused(error.message),
            ployz_core::RpcErrorCode::InvalidArgument
            | ployz_core::RpcErrorCode::Ambiguous
            | ployz_core::RpcErrorCode::Unsupported
            | ployz_core::RpcErrorCode::Unavailable
            | ployz_core::RpcErrorCode::Internal
            | ployz_core::RpcErrorCode::Unauthenticated
            | ployz_core::RpcErrorCode::ConfirmationRequired
            | ployz_core::RpcErrorCode::Unknown(_) => Refusal::Zfs(error.message),
        })
}

/// Refuse with no bytes of the Volume unless `recipients` accepts `peer` and it is no
/// preview's.
async fn admit<R: Recipients>(
    recipients: &R,
    peer: IpAddr,
    volume: &DockerVolumeName,
    snapshot: Option<&SnapshotName>,
) -> Result<(MachineId, Removal), Response> {
    // A preview's data stays on its home Server, so no peer pulls it.
    if ployz_core::PreviewNamespace::holding(volume).is_some() {
        tracing::warn!(%peer, %volume, "send stream refused: a preview's Volume");
        return Err((
            StatusCode::FORBIDDEN,
            format!("{volume} is a preview's data, which stays on its own Server"),
        )
            .into_response());
    }
    match recipients.admission(peer).await {
        Ok(Some(admitted)) => Ok(admitted),
        Ok(None) => {
            tracing::warn!(
                %peer,
                %volume,
                snapshot = snapshot.map(SnapshotName::as_str),
                "send stream refused: no Server of this Cluster has this address"
            );
            Err((
                StatusCode::FORBIDDEN,
                format!("this Server sends {volume} only to a Server of its Cluster"),
            )
                .into_response())
        }
        Err(error) => {
            tracing::warn!(%peer, %volume, %error, "send stream refused: records unread");
            Err((
                StatusCode::SERVICE_UNAVAILABLE,
                format!("this Server could not read who may receive {volume}"),
            )
                .into_response())
        }
    }
}

enum Refusal {
    /// No such copy or stream here; the puller may start over from a full send.
    Unknown(String),
    /// The copy is mid-pull here; the puller keeps what it holds.
    Refused(String),
    /// Born data to a pull that does not claim the capability.
    Incapable(String),
    Zfs(String),
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        match self {
            Self::Unknown(what) => (StatusCode::NOT_FOUND, what).into_response(),
            Self::Refused(why) => (StatusCode::CONFLICT, why).into_response(),
            Self::Incapable(why) => (StatusCode::FORBIDDEN, why).into_response(),
            Self::Zfs(error) => (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
        }
    }
}

/// The bound in bytes of the copy this Machine holds for `name`, so a Machine about to
/// pull it can size its slot before any stream flows.
async fn bound(programs: &Programs, name: &DockerVolumeName) -> Result<String, Refusal> {
    let root = resolve_root(programs, name).await?;
    let mut output = lines(
        &programs.zfs,
        &["get", "-Hp", "-o", "value", "refquota", &root],
        Exit::Status,
    )
    .await?;
    match output.pop() {
        Some(value) if value.parse::<u64>().is_ok() => Ok(value),
        other => Err(Refusal::Zfs(format!(
            "{root} reports refquota {other:?}, not a byte count"
        ))),
    }
}

/// The dataset holding this Machine's copy of `name`. A stopped writer parks its root in
/// the slot until the target promotes, and the target still pulls the final increment
/// from there.
async fn resolve_root(programs: &Programs, name: &DockerVolumeName) -> Result<String, Refusal> {
    let pools = lines(&programs.zpool, &machine_pool::ZPOOL_LIST, Exit::Status).await?;
    let pool = machine_pool::one_usable(&pools.join("\n"))
        .map_err(|error| Refusal::Zfs(error.to_string()))?
        .ok_or_else(|| {
            Refusal::Unknown("no Machine Pool is imported on this Machine".to_owned())
        })?;
    let filesystems = lines(
        &programs.zfs,
        &["list", "-H", "-o", "name", "-t", "filesystem"],
        Exit::Status,
    )
    .await?;
    let layout = DatasetLayout::new(pool.name());
    [layout.root(name), layout.slot_fs(name)]
        .into_iter()
        .find(|dataset| filesystems.contains(dataset))
        .ok_or_else(|| Refusal::Unknown(format!("Volume {name} has no writer on this Machine")))
}

/// The `zfs send` arguments for `stream` of the dataset `root` the plugin chose.
async fn stream_args(
    programs: &Programs,
    stream: &SendStream,
    root: &str,
) -> Result<Vec<String>, Refusal> {
    let snapshots = lines(
        &programs.zfs,
        &[
            "list",
            "-H",
            "-o",
            "name,guid",
            "-t",
            "snapshot",
            "-d",
            "1",
            root,
        ],
        Exit::Listing,
    )
    .await?;
    let snapshots: Vec<(&str, &str)> = snapshots
        .iter()
        .filter_map(|line| line.split_once('\t'))
        .collect();
    let (target, base) = match &stream.source {
        SendSource::Full { target } => (target, None),
        SendSource::Incremental { base, target } => (target, Some(base)),
        SendSource::Resume { target, .. } => (target, None),
    };
    let target = format!("{root}@{target}");
    if !snapshots.iter().any(|(name, _)| *name == target) {
        return Err(Refusal::Unknown(format!(
            "snapshot {target} does not exist"
        )));
    }
    if let SendSource::Resume { token, .. } = &stream.source {
        let args = ["send", "-nvP", "-t", token];
        let output = host_command::run_c(&programs.zfs, &args, host_command::Deadline::of(&args))
            .await
            .map_err(|error| Refusal::Zfs(format!("could not inspect resume token: {error}")))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !output.status.success() {
            // A token naming a snapshot this writer no longer holds names a stream this
            // Machine cannot send, so the puller drops its partial receive and asks for a
            // full send. That is judged against the listing above, which succeeded, not by
            // ZFS's message: a lookup that failed for another reason reads the same. Any
            // other failure is this Machine's, and the puller keeps its copy.
            let message = format!("resume token cannot be sent from {root}: {}", stderr.trim());
            let contents = stdout.lines().chain(stderr.lines());
            return Err(if names_a_missing_snapshot(contents, &snapshots) {
                Refusal::Unknown(message)
            } else {
                Refusal::Zfs(message)
            });
        }
        let mut names = stdout
            .lines()
            .chain(stderr.lines())
            .filter_map(|line| line.trim().strip_prefix("toname = "));
        if names.next() != Some(target.as_str()) || names.next().is_some() {
            return Err(Refusal::Unknown(format!(
                "resume token does not match requested snapshot {target}"
            )));
        }
        return Ok(vec!["-t".to_owned(), token.clone()]);
    }
    let mut args = vec!["-c".to_owned()];
    if let Some(base) = base {
        let base_guid = base.to_string();
        let Some((base_name, _)) = snapshots.iter().find(|(_, guid)| *guid == base_guid) else {
            return Err(Refusal::Unknown(format!(
                "snapshot {base} is not on {root}; the mirror's base must come from this writer"
            )));
        };
        args.push("-i".to_owned());
        args.push((*base_name).to_owned());
    }
    args.push(target);
    Ok(args)
}

async fn estimate(programs: &Programs, args: &[String]) -> Result<Option<u64>, Refusal> {
    let args: Vec<&str> = ["send", "-nP"]
        .into_iter()
        .chain(args.iter().map(String::as_str))
        .collect();
    let output =
        match host_command::run_c(&programs.zfs, &args, host_command::Deadline::of(&args)).await {
            Ok(output) => output,
            Err(error) => {
                return match host_command::not_responding(&error) {
                    Some(call) => Err(Refusal::Zfs(call.to_string())),
                    None => Ok(None),
                };
            }
        };
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("size"))
        .find_map(|size| size.trim().parse().ok()))
}

/// Whether the `toguid` or `fromguid` that `zfs send -v -t` prints for a token is a
/// snapshot missing from `snapshots`, this Machine's `(name, guid)` listing.
fn names_a_missing_snapshot<'a>(
    contents: impl Iterator<Item = &'a str>,
    snapshots: &[(&str, &str)],
) -> bool {
    contents
        .filter_map(|line| {
            let line = line.trim();
            line.strip_prefix("toguid = 0x")
                .or_else(|| line.strip_prefix("fromguid = 0x"))
        })
        .filter_map(|hex| u64::from_str_radix(hex, 16).ok())
        .filter(|guid| *guid != 0)
        .any(|guid| {
            !snapshots
                .iter()
                .any(|(_, held)| held.parse::<u64>() == Ok(guid))
        })
}

async fn lines(program: &Path, args: &[&str], exit: Exit) -> Result<Vec<String>, Refusal> {
    let output = host_command::run(program, args, host_command::Deadline::of(args))
        .await
        .map_err(|error| Refusal::Zfs(format!("could not run {}: {error}", program.display())))?;
    if exit.judge(&output) != Ran::Succeeded {
        return Err(Refusal::Zfs(format!(
            "{} {} failed: {}",
            program.display(),
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use axum::http::Uri;
    use ployz_core::{RpcError, RpcErrorCode, SnapshotGuid, VolumeOrigin};
    use tokio::net::UnixListener;

    use super::*;
    use crate::test_dir::TestDir;

    const ORIGIN: &str = "81dabf1205b4218f99ea90cd1fef0a73ab0bbe0c0d3cb8e7d6fb5ed8bb0d1e07";

    /// The plugin's answer for `target` of `name`, as this test's Machine holds them.
    fn point(name: &str, target: &str) -> Result<SendPoint, RpcError> {
        let (dataset, guid, origin) = match name {
            "data" => ("tank/ployz/data", 12, None),
            "slotted" => ("tank/ployz-mirror/slotted/fs", 22, None),
            "flaky" => ("tank/ployz/flaky", 12, None),
            "born" => (
                "tank/ployz/born",
                12,
                Some(VolumeOrigin::parse(ORIGIN).unwrap()),
            ),
            "wrong" => ("tank/ployz/wrong", 12, None),
            "pulling" => {
                return Err(RpcError::new(
                    RpcErrorCode::Conflict,
                    "Volume pulling is still being pulled on this Server",
                ));
            }
            _ => {
                return Err(RpcError::new(
                    RpcErrorCode::NotFound,
                    format!("Volume {name} has no writer on this Machine"),
                ));
            }
        };
        if target != "w-1-2" {
            return Err(RpcError::new(
                RpcErrorCode::NotFound,
                format!("snapshot {dataset}@{target} does not exist"),
            ));
        }
        Ok(SendPoint {
            dataset: dataset.to_owned(),
            guid: SnapshotGuid::new(guid),
            origin,
        })
    }

    /// Answers `Volume.SendPoint` from [`point`] on a socket under `dir`.
    fn plugin(dir: &TestDir) -> PathBuf {
        let socket = dir.0.join("plugin.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let router = Router::new().fallback(axum::routing::post(
            |uri: Uri, axum::Json(request): axum::Json<SendPointRequest>| async move {
                assert_eq!(uri.path(), format!("/{SEND_POINT_ROUTE}"));
                axum::Json(point(request.name.as_str(), request.target.as_str()))
            },
        ));
        tokio::spawn(axum::serve(listener, router).into_future());
        socket
    }

    const POOLS: &str = "tank\t4294967296\t0\t4294967296\tONLINE\toff\nold\t4294967296\t0\t4294967296\tONLINE\ton\n";

    fn peer_machine() -> MachineId {
        MachineId::parse("b".repeat(32)).unwrap()
    }

    /// Serves every peer.
    #[derive(Clone)]
    struct ToAll(CancellationToken);

    impl Recipients for ToAll {
        type Error = &'static str;

        async fn admission(&self, _: IpAddr) -> Result<Option<(MachineId, Removal)>, Self::Error> {
            Ok(Some((
                peer_machine(),
                self.0
                    .clone()
                    .cancelled_owned()
                    .map(|()| io::ErrorKind::PermissionDenied)
                    .boxed(),
            )))
        }

        fn made_stamp(&self, _: &ployz_core::baton::StampedBaton) -> bool {
            true
        }
    }

    /// Answers each ask from a fixed table.
    #[derive(Clone)]
    struct Asked(fn(IpAddr) -> Result<bool, &'static str>);

    impl Recipients for Asked {
        type Error = &'static str;

        async fn admission(
            &self,
            peer: IpAddr,
        ) -> Result<Option<(MachineId, Removal)>, Self::Error> {
            Ok((self.0)(peer)?.then(|| (peer_machine(), std::future::pending().boxed())))
        }

        fn made_stamp(&self, _: &ployz_core::baton::StampedBaton) -> bool {
            false
        }
    }

    async fn start(dir: &TestDir, pools: &str) -> (String, CancellationToken) {
        start_for(dir, pools, ToAll(CancellationToken::new())).await
    }

    async fn start_for(
        dir: &TestDir,
        pools: &str,
        recipients: impl Recipients,
    ) -> (String, CancellationToken) {
        let (zfs, zpool) = programs(dir, pools);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let shutdown = CancellationToken::new();

        tokio::spawn(serve(
            listener,
            (zfs, zpool),
            plugin(dir),
            recipients,
            shutdown.clone(),
        ));
        (format!("http://{address}"), shutdown)
    }

    fn programs(dir: &TestDir, pools: &str) -> (PathBuf, PathBuf) {
        fs::create_dir_all(&dir.0).unwrap();
        let zpool = dir.0.join("zpool");
        fs::write(
            &zpool,
            format!("#!/bin/sh\nprintf '{}'\n", pools.escape_default()),
        )
        .unwrap();
        fs::set_permissions(&zpool, fs::Permissions::from_mode(0o755)).unwrap();
        let zfs = dir.0.join("zfs");
        fs::write(
            &zfs,
            r#"#!/bin/sh
begin() {
  head -c 8 /dev/zero
  printf '\254\313\272\365\002\000\000\000\001\000\000\000\000\000\000\000'
  head -c 16 /dev/zero
  printf "\\$(printf %03o "$1")"
  head -c 271 /dev/zero
}
case "$*" in
  'list -H -o name -t filesystem') printf 'old\nold/ployz\nold/ployz/data\ntank\ntank/ployz\ntank/ployz/data\ntank/ployz-mirror/other\ntank/ployz-mirror/slotted\ntank/ployz-mirror/slotted/fs\ntank/ployz/flaky\n' ;;
  'list -H -o name,guid -t snapshot -d 1 tank/ployz/data') printf 'tank/ployz/data@w-1-1\t11\ntank/ployz/data@w-1-2\t12\n' ;;
  'list -H -o name,guid -t snapshot -d 1 tank/ployz-mirror/slotted/fs') printf 'tank/ployz-mirror/slotted/fs@w-1-1\t21\ntank/ployz-mirror/slotted/fs@w-1-2\t22\n' ;;
  'list -H -o name,guid -t snapshot -d 1 tank/ployz/flaky') printf 'tank/ployz/flaky@w-1-2\t12\n'; echo 'cannot iterate snapshots: I/O error' >&2 ;;
  'send -c tank/ployz/data@w-1-2') begin 12
    if [ -p "$0.child" ]; then exec 3>"$0.child"; exec yes; fi
    printf 'full stream' ;;
  'send -c tank/ployz-mirror/slotted/fs@w-1-2') begin 22; printf 'full slot stream' ;;
  'send -c -i tank/ployz-mirror/slotted/fs@w-1-1 tank/ployz-mirror/slotted/fs@w-1-2') begin 22; printf 'incremental slot stream' ;;
  'send -nvP -t slot-token') printf 'resume token contents:\n\ttoname = tank/ployz-mirror/slotted/fs@w-1-2\n' ;;
  'send -t slot-token') begin 22; printf 'resumed slot stream' ;;
  'send -c -i tank/ployz/data@w-1-1 tank/ployz/data@w-1-2') begin 12; printf 'incremental stream' ;;
  'send -nvP -t token-1') printf 'resume token contents:\n\ttoname = tank/ployz/data@w-1-2\n' >&2 ;;
  'send -nvP -t token-other') printf 'resume token contents:\n\ttoname = tank/ployz/sibling@w-1-2\n' ;;
  'send -nvP -t token-old') printf 'resume token contents:\n\ttoname = old/ployz/data@w-1-2\n' ;;
  'send -nvP -t token-wrong-target') printf 'resume token contents:\n\ttoname = tank/ployz/data@w-1-1\n' ;;
  'send -nvP -t token-missing') printf 'resume token contents:\n\ttoname = tank/ployz/data@w-1-3\n' ;;
  'send -nvP -t token-child') printf 'resume token contents:\n\ttoname = tank/ployz/data/child@w-1-2\n' ;;
  'send -nvP -t token-pruned') printf 'resume token contents:\nnvlist version: 0\n\tfromguid = 0x1f\n\ttoguid = 0xc\n\ttoname = tank/ployz/data@w-1-2\ncannot resume send: incremental source 0x1f no longer exists\n' >&2; exit 1 ;;
  'send -nvP -t token-io') printf 'resume token contents:\nnvlist version: 0\n\tfromguid = 0xb\n\ttoguid = 0xc\n\ttoname = tank/ployz/data@w-1-2\ncannot resume send: incremental source 0xb no longer exists\n' >&2; exit 1 ;;
  'send -t token-other') printf 'unrelated stream' ;;
  'list -H -o name,guid -t snapshot -d 1 tank/ployz/born') printf 'tank/ployz/born@w-1-2\t12\n' ;;
  'send -c tank/ployz/born@w-1-2') begin 12; printf 'born stream' ;;
  'list -H -o name,guid -t snapshot -d 1 tank/ployz/wrong') printf 'tank/ployz/wrong@w-1-2\t12\n' ;;
  'send -c tank/ployz/wrong@w-1-2') begin 99; printf 'wrong stream' ;;
  'send -t token-1') begin 12; printf 'resumed stream' ;;
  'get -Hp -o value refquota tank/ployz/data') printf '1073741824\n' ;;
  'get -Hp -o value refquota tank/ployz-mirror/slotted/fs') printf 'none\n' ;;
  *) echo "unexpected: $*" >&2; exit 2 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&zfs, fs::Permissions::from_mode(0o755)).unwrap();
        (zfs, zpool)
    }

    #[tokio::test]
    async fn removal_stops_a_send_even_when_the_reader_stalls_after_begin() {
        use futures_util::StreamExt;
        use nix::{sys::stat::Mode, unistd::mkfifo};
        use tokio::{io::AsyncReadExt, net::unix::pipe};

        let dir = TestDir::new("held-send");
        let removed = CancellationToken::new();
        let (zfs, zpool) = programs(&dir, POOLS);
        let sender = Sender {
            programs: Programs {
                zfs,
                zpool,
                plugin: Plugin::at(plugin(&dir)),
            },
            recipients: ToAll(removed.clone()),
        };
        let path = dir.0.join("zfs.child");
        mkfifo(&path, Mode::S_IRWXU).unwrap();
        let mut child = pipe::OpenOptions::new().open_receiver(path).unwrap();
        let response = send(
            State(sender.clone()),
            ConnectInfo(SocketAddr::new(MEMBER, 1)),
            Request::get("/volume-send/data?target=w-1-2")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut body = response.into_body().into_data_stream();
        assert_eq!(
            body.next().await.unwrap().unwrap().len(),
            begin::RECORD_BYTES
        );
        assert!(body.next().await.unwrap().is_ok());
        removed.cancel();
        assert_eq!(child.read(&mut [0]).await.unwrap(), 0);
        assert!(body.next().await.unwrap().is_err());
        for request in [
            Request::get("/volume-bound/data")
                .body(Body::empty())
                .unwrap(),
            Request::post(protocol::MIRROR_PATH)
                .body(Body::from(r#"{"name":"data","slot":"1"}"#))
                .unwrap(),
        ] {
            let peer = ConnectInfo(SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 1)));
            let response = send(State(sender.clone()), peer, request).await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
    }

    async fn get(base: &str, path: &str) -> (StatusCode, String) {
        let response = ployz_core::http_client()
            .get(format!("{base}{path}"))
            .send()
            .await
            .unwrap();
        text(response).await
    }

    /// A reply's status and text, after the BEGIN record a stream opens with.
    async fn text(response: reqwest::Response) -> (StatusCode, String) {
        let status = response.status();
        let body = response.bytes().await.unwrap();
        let text = match (
            body.get(..begin::RECORD_BYTES),
            body.get(begin::RECORD_BYTES..),
        ) {
            (Some(record), Some(text)) if status == StatusCode::OK => {
                let toguid = u64::from_le_bytes(record.get(40..48).unwrap().try_into().unwrap());
                begin::check(record.try_into().unwrap(), toguid).unwrap();
                text
            }
            _ => &body,
        };
        (status, String::from_utf8_lossy(text).into_owned())
    }

    /// `get` from the loopback source address `from`.
    async fn get_from(from: IpAddr, base: &str, path: &str) -> (StatusCode, String) {
        let client = ployz_core::http_client_builder()
            .local_address(from)
            .build()
            .unwrap();
        let response = client.get(format!("{base}{path}")).send().await.unwrap();
        text(response).await
    }

    const MEMBER: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 1));
    const STRANGER: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 2));

    /// One peer is a Server of the Cluster, the other is not.
    fn member(peer: IpAddr) -> Result<bool, &'static str> {
        Ok(peer == MEMBER)
    }

    #[tokio::test]
    async fn serves_a_member_and_refuses_any_other_before_zfs_runs() {
        let dir = TestDir::new("ployzd-volume-send");
        let (base, shutdown) = start_for(&dir, POOLS, Asked(member)).await;
        assert_eq!(
            get_from(MEMBER, &base, "/volume-send/data?target=w-1-2&base=11").await,
            (StatusCode::OK, "incremental stream".to_owned())
        );
        assert_eq!(
            get_from(MEMBER, &base, "/volume-bound/data").await,
            (StatusCode::OK, "1073741824".to_owned())
        );
        for (from, path) in [
            (STRANGER, "/volume-send/data?target=w-1-2"),
            (STRANGER, "/volume-send/data?target=w-1-2&token=token-1"),
            (STRANGER, "/volume-bound/data"),
        ] {
            let (status, body) = get_from(from, &base, path).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
            assert!(
                body.contains("only to a Server of its Cluster"),
                "{path}: {body}"
            );
            assert!(!body.contains("stream"), "no bytes of the Volume: {body}");
        }
        shutdown.cancel();
    }

    #[tokio::test]
    async fn sends_no_preview_volume_even_to_a_member() {
        let dir = TestDir::new("ployzd-volume-send");
        let (base, shutdown) = start_for(&dir, POOLS, Asked(member)).await;
        let preview = "pv-0123456789abcdef-01234567-00c0ffee_data";
        for path in [
            format!("/volume-send/{preview}?target=w-1-2"),
            format!("/volume-bound/{preview}"),
        ] {
            let (status, body) = get_from(MEMBER, &base, &path).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
            assert!(body.contains("a preview's data"), "{path}: {body}");
        }
        shutdown.cancel();
    }

    #[tokio::test]
    async fn refuses_every_stream_while_its_records_are_unread() {
        let dir = TestDir::new("ployzd-volume-send");
        let unread = Asked(|_| Err("Cluster store is not available"));
        let (base, shutdown) = start_for(&dir, POOLS, unread).await;
        for path in ["/volume-send/data?target=w-1-2", "/volume-bound/data"] {
            let (status, body) = get(&base, path).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}: {body}");
            assert!(!body.contains("Cluster store"), "{path}: {body}");
        }
        shutdown.cancel();
    }

    #[tokio::test]
    async fn streams_full_incremental_and_resumed_sends() {
        let dir = TestDir::new("ployzd-volume-send");
        let (base, shutdown) = start(&dir, POOLS).await;
        assert_eq!(
            get(&base, "/volume-send/data?target=w-1-2").await,
            (StatusCode::OK, "full stream".to_owned())
        );
        assert_eq!(
            get(&base, "/volume-send/data?target=w-1-2&base=11").await,
            (StatusCode::OK, "incremental stream".to_owned())
        );
        assert_eq!(
            get(&base, "/volume-send/data?target=w-1-2&token=token-1").await,
            (StatusCode::OK, "resumed stream".to_owned())
        );
        shutdown.cancel();
    }

    #[tokio::test]
    async fn answers_the_bound_of_the_copy_it_holds() {
        let dir = TestDir::new("ployzd-volume-send");
        let (base, shutdown) = start(&dir, POOLS).await;
        assert_eq!(
            get(&base, "/volume-bound/data").await,
            (StatusCode::OK, "1073741824".to_owned())
        );
        let (status, body) = get(&base, "/volume-bound/slotted").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert!(body.contains("not a byte count"), "{body}");
        let (status, body) = get(&base, "/volume-bound/missing").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert!(body.contains("has no writer on this Machine"), "{body}");
        shutdown.cancel();
    }

    #[tokio::test]
    async fn streams_from_the_slot_of_a_stopped_writer() {
        let dir = TestDir::new("ployzd-volume-send");
        let (base, shutdown) = start(&dir, POOLS).await;
        assert_eq!(
            get(&base, "/volume-send/slotted?target=w-1-2").await,
            (StatusCode::OK, "full slot stream".to_owned())
        );
        assert_eq!(
            get(&base, "/volume-send/slotted?target=w-1-2&base=21").await,
            (StatusCode::OK, "incremental slot stream".to_owned())
        );
        assert_eq!(
            get(&base, "/volume-send/slotted?target=w-1-2&token=slot-token").await,
            (StatusCode::OK, "resumed slot stream".to_owned())
        );
        for (path, reason) in [
            (
                "/volume-send/slotted?target=w-1-2&base=11",
                "not on tank/ployz-mirror/slotted/fs",
            ),
            (
                "/volume-send/slotted?target=w-1-2&token=token-1",
                "does not match",
            ),
            (
                "/volume-send/data?target=w-1-2&token=slot-token",
                "does not match",
            ),
        ] {
            let (status, body) = get(&base, path).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
            assert!(body.contains(reason), "{path}: {body}");
        }
        shutdown.cancel();
    }

    #[tokio::test]
    async fn refuses_streams_this_machine_cannot_send() {
        let dir = TestDir::new("ployzd-volume-send");
        let (base, shutdown) = start(&dir, POOLS).await;
        for (path, reason) in [
            ("/volume-send/other?target=w-1-2", "no writer"),
            ("/volume-send/data?target=w-1-3", "does not exist"),
            (
                "/volume-send/data?target=w-1-2&base=99",
                "not on tank/ployz/data",
            ),
            ("/volume-send/data", "no such send stream"),
            (
                "/volume-send/data?target=w-1-2&base=11&token=t",
                "no such send stream",
            ),
            ("/other", "no such send stream"),
        ] {
            let (status, body) = get(&base, path).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
            assert!(body.contains(reason), "{path}: {body}");
        }
        shutdown.cancel();
    }

    #[tokio::test]
    async fn refuses_the_bound_without_one_usable_machine_pool() {
        let both_writable = POOLS.replace("ONLINE\ton", "ONLINE\toff");
        for (pools, status, reason) in [
            ("", StatusCode::NOT_FOUND, "no Machine Pool"),
            (
                both_writable.as_str(),
                StatusCode::INTERNAL_SERVER_ERROR,
                "ambiguous",
            ),
        ] {
            let dir = TestDir::new("ployzd-volume-send");
            let (base, shutdown) = start(&dir, pools).await;
            let (actual, body) = get(&base, "/volume-bound/data").await;
            assert_eq!(actual, status, "{body}");
            assert!(body.contains(reason), "{body}");
            shutdown.cancel();
        }
    }

    #[tokio::test]
    async fn resumed_sends_require_the_requested_root_and_target() {
        let dir = TestDir::new("ployzd-volume-send");
        let (base, shutdown) = start(&dir, POOLS).await;
        let (status, body) = get(&base, "/volume-send/data?token=token-other").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        for token in [
            "token-other",
            "token-old",
            "token-wrong-target",
            "token-missing",
            "token-child",
        ] {
            let path = format!("/volume-send/data?target=w-1-2&token={token}");
            let (status, body) = get(&base, &path).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
            assert!(body.contains("does not match"), "{path}: {body}");
        }
        let (status, body) = get(&base, "/volume-send/other?target=w-1-2&token=token-other").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        let (status, body) = get(&base, "/volume-send/data?target=w-1-2&token=token-1").await;
        assert_eq!(
            (status, body),
            (StatusCode::OK, "resumed stream".to_owned())
        );
        shutdown.cancel();
    }

    #[tokio::test]
    async fn a_token_whose_base_the_writer_pruned_is_no_stream_but_a_zfs_failure_is() {
        // The puller answers 404 by dropping its partial receive and asking for a full
        // send, so a stale token must not read as this Machine failing.
        let dir = TestDir::new("ployzd-volume-send");
        let (base, shutdown) = start(&dir, POOLS).await;
        let (status, body) = get(&base, "/volume-send/data?target=w-1-2&token=token-pruned").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert!(body.contains("no longer exists"), "{body}");
        assert!(!body.contains("token-pruned"), "{body}");
        // A lookup that failed while this writer still holds both snapshots is this
        // Machine's failure, whatever ZFS says, and the puller must keep its copy.
        let (status, body) = get(&base, "/volume-send/data?target=w-1-2&token=token-io").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        // A listing ZFS cut short on an error exits 0, and is no evidence of a pruned base.
        let (status, body) = get(&base, "/volume-send/flaky?target=w-1-2&token=token-pruned").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        shutdown.cancel();
    }

    #[tokio::test]
    async fn sends_an_origin_only_to_a_pull_that_claims_it() {
        let dir = TestDir::new("ployzd-volume-send");
        let (base, shutdown) = start(&dir, POOLS).await;
        let client = ployz_core::http_client();
        let path = format!("{base}/volume-send/born?target=w-1-2");
        let claimed = client
            .get(&path)
            .header(
                ployz_core::CAPABILITIES_HEADER,
                ployz_core::VOLUME_ORIGIN_CAPABILITY,
            )
            .send()
            .await
            .unwrap();
        assert_eq!(
            claimed
                .headers()
                .get(ployz_core::ORIGIN_HEADER)
                .and_then(|value| value.to_str().ok()),
            Some(ORIGIN)
        );
        assert_eq!(
            text(claimed).await,
            (StatusCode::OK, "born stream".to_owned())
        );
        // A pull that cannot keep the origin would receive born data as Legacy.
        let (status, body) = get(&base, "/volume-send/born?target=w-1-2").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert!(
            body.contains(ployz_core::VOLUME_ORIGIN_CAPABILITY),
            "{body}"
        );
        assert!(!body.contains("stream"), "no bytes of the Volume: {body}");
        // Legacy data carries no header, whatever the pull claims.
        let legacy = client
            .get(format!("{base}/volume-send/data?target=w-1-2"))
            .header(
                ployz_core::CAPABILITIES_HEADER,
                ployz_core::VOLUME_ORIGIN_CAPABILITY,
            )
            .send()
            .await
            .unwrap();
        assert!(legacy.headers().get(ployz_core::ORIGIN_HEADER).is_none());
        shutdown.cancel();
    }

    #[tokio::test]
    async fn refuses_a_stream_that_builds_another_snapshot_before_any_byte_leaves() {
        let dir = TestDir::new("ployzd-volume-send");
        let (base, shutdown) = start(&dir, POOLS).await;
        let (status, body) = get(&base, "/volume-send/wrong?target=w-1-2").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert!(body.contains("builds snapshot 99, not 12"), "{body}");
        assert!(!body.contains("wrong stream"), "{body}");
        // A copy mid-pull here is refused so the puller keeps what it holds.
        let (status, body) = get(&base, "/volume-send/pulling?target=w-1-2").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        shutdown.cancel();
    }
}
