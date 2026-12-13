//! Internal DNS on the wire: the request handler, forwarding of every other name to
//! the upstream resolvers, and the bounded drain at shutdown.

use std::{
    fs, io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use hickory_proto::{
    op::{Header, Message, MessageType, Metadata, ResponseCode},
    serialize::binary::{BinDecodable, BinDecoder, BinEncodable, BinEncoder},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use super::{
    PORT, TCP_REQUEST_TIMEOUT,
    projection::{Answers, ResponsePlan},
    spec::FileStamp,
};

const FORWARD_TIMEOUT: Duration = Duration::from_secs(3);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub(super) struct Upstreams(Arc<UpstreamSource>);

enum UpstreamSource {
    Fixed(Vec<SocketAddr>),
    ResolvConf {
        path: PathBuf,
        skip: Ipv4Addr,
        state: Mutex<ResolvConf>,
    },
}

#[derive(Default)]
struct ResolvConf {
    stamp: Option<FileStamp>,
    text: Option<String>,
    nameservers: Vec<SocketAddr>,
}

impl Upstreams {
    pub(super) fn of(fixed: &[SocketAddr], resolv_conf: &Path, listen: Ipv4Addr) -> Self {
        if fixed.is_empty() {
            Self::follow(resolv_conf, listen)
        } else {
            Self::fixed(fixed.to_vec())
        }
    }

    pub(super) fn fixed(addresses: Vec<SocketAddr>) -> Self {
        Self(Arc::new(UpstreamSource::Fixed(addresses)))
    }

    fn follow(path: &Path, listen: Ipv4Addr) -> Self {
        let upstreams = Self(Arc::new(UpstreamSource::ResolvConf {
            path: path.to_path_buf(),
            skip: listen,
            state: Mutex::new(ResolvConf::default()),
        }));
        upstreams.reload_if_changed();
        upstreams
    }

    pub(super) fn snapshot(&self) -> Vec<SocketAddr> {
        match &*self.0 {
            UpstreamSource::Fixed(addresses) => addresses.clone(),
            UpstreamSource::ResolvConf { state, .. } => state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .nameservers
                .clone(),
        }
    }

    pub(super) fn reload_if_changed(&self) -> bool {
        let UpstreamSource::ResolvConf { path, skip, state } = &*self.0 else {
            return false;
        };
        let mut state = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let stamp = FileStamp::of(path);
        if stamp.is_some() && stamp == state.stamp {
            return false;
        }
        let text = match fs::read_to_string(path) {
            Ok(text) => {
                state.stamp = stamp;
                Some(text)
            }
            Err(error) => {
                if state.text.is_some() {
                    eprintln!(
                        "failed to load DNS upstreams from {}: {error}",
                        path.display(),
                        error = ployz_core::error_chain::inline(&error),
                    );
                }
                None
            }
        };
        if state.text == text {
            return false;
        }
        state.nameservers = text
            .as_deref()
            .map(|text| nameservers_from_resolv_conf(text, *skip))
            .unwrap_or_default();
        state.text = text;
        true
    }
}

#[derive(Clone)]
pub(super) struct Handler {
    answers: Answers,
    upstreams: Upstreams,
}

#[derive(Clone, Copy)]
enum Transport {
    Tcp,
    Udp,
}

impl Handler {
    pub(super) fn new(answers: Answers, upstreams: Upstreams) -> Self {
        Self { answers, upstreams }
    }

    async fn reply(&self, bytes: &[u8], peer: SocketAddr, via: Transport) -> Option<Vec<u8>> {
        let header = Header::read(&mut BinDecoder::new(bytes)).ok()?;
        let meta = header.metadata;
        if meta.message_type != MessageType::Query
            || peer.port() == 0
            || peer.ip().is_unspecified()
            || matches!(peer.ip(), IpAddr::V4(ip) if ip.is_broadcast())
        {
            return None;
        }
        let malformed = || {
            Message::error_msg(meta.id, meta.op_code, ResponseCode::FormErr)
                .to_vec()
                .ok()
        };
        if header.counts.queries != 1 {
            return malformed();
        }
        let Ok(request) = Message::from_vec(bytes) else {
            return malformed();
        };
        let question = request.queries.first()?;
        let max = match via {
            Transport::Tcp => u16::MAX,
            Transport::Udp => request.max_payload(),
        };
        let mut reply = Message::response(meta.id, meta.op_code);
        reply.metadata = Metadata::response_from_request(&meta);
        let plan = self
            .answers
            .settled_plan(question.name(), question.query_type(), peer.ip())
            .await;
        let (code, records) = match plan {
            ResponsePlan::Internal { code, answers } => (code, answers),
            ResponsePlan::UnknownCaller => (ResponseCode::NXDomain, Vec::new()),
            ResponsePlan::Forward => match self.forward(bytes, via).await {
                Ok(mut upstream) => {
                    upstream.queries = request.queries;
                    upstream.signature = None;
                    return encode(&upstream, max);
                }
                Err(error) => {
                    eprintln!("Internal DNS forwarding failed: {error}");
                    reply.metadata.response_code = ResponseCode::ServFail;
                    reply.queries = request.queries;
                    return encode(&reply, max);
                }
            },
        };
        reply.metadata.authoritative = true;
        reply.metadata.recursion_available = true;
        reply.metadata.response_code = code;
        reply.queries = request.queries;
        reply.edns = request.edns;
        reply.answers = records;
        encode(&reply, max)
    }

    async fn forward(&self, bytes: &[u8], via: Transport) -> io::Result<Message> {
        let mut last = io::Error::other("no upstream DNS servers configured");
        for upstream in self.upstreams.snapshot() {
            let query = async {
                match via {
                    Transport::Udp => forward_udp(bytes, upstream).await,
                    Transport::Tcp => forward_tcp(bytes, upstream).await,
                }
            };
            last = match tokio::time::timeout(FORWARD_TIMEOUT, query).await {
                Ok(Ok(reply)) => return Ok(reply),
                Ok(Err(error)) => error,
                Err(_) => io::Error::new(io::ErrorKind::TimedOut, "DNS upstream timed out"),
            };
        }
        Err(last)
    }

    async fn tcp(
        &self,
        mut stream: TcpStream,
        peer: SocketAddr,
        stop: CancellationToken,
    ) -> io::Result<()> {
        loop {
            let bytes = tokio::select! {
                biased;
                () = stop.cancelled() => return Ok(()),
                read = tokio::time::timeout(TCP_REQUEST_TIMEOUT, read_frame(&mut stream)) => read??,
            };
            if let Some(reply) = self.reply(&bytes, peer, Transport::Tcp).await {
                tokio::time::timeout(TCP_REQUEST_TIMEOUT, write_frame(&mut stream, &reply))
                    .await??;
            }
        }
    }
}

fn encode(reply: &Message, max: u16) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = BinEncoder::new(&mut bytes);
    encoder.set_max_size(max);
    reply.emit(&mut encoder).ok()?;
    Some(bytes)
}

// Stop accepting first. Queued datagrams stay on the inherited socket and
// each accepted task owns its response all the way through send_to.
pub(super) async fn run_server(
    handler: Handler,
    udp: UdpSocket,
    tcp: TcpListener,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let udp = Arc::new(udp);
    let mut buffer = vec![0; usize::from(u16::MAX)];
    let mut replies = JoinSet::new();
    while !shutdown.is_cancelled() {
        tokio::select! {
            () = shutdown.cancelled() => break,
            Some(done) = replies.join_next() => done.map_err(io::Error::other)?,
            datagram = udp.recv_from(&mut buffer) => {
                let (length, peer) = match datagram {
                    Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => continue,
                    result => result?,
                };
                let Some(bytes) = buffer.get(..length) else { continue };
                let packet = bytes.to_vec();
                let socket = Arc::clone(&udp);
                let handler = handler.clone();
                replies.spawn(async move {
                    if let Some(reply) = handler.reply(&packet, peer, Transport::Udp).await {
                        let _ = socket.send_to(&reply, peer).await;
                    }
                });
            }
            accepted = tcp.accept() => {
                let (stream, peer) = match accepted {
                    Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => continue,
                    result => result?,
                };
                let stop = shutdown.clone();
                let handler = handler.clone();
                replies.spawn(async move {
                    let _ = handler.tcp(stream, peer, stop).await;
                });
            }
        }
    }
    let drain = async { while replies.join_next().await.is_some() {} };
    if tokio::time::timeout(DRAIN_TIMEOUT, drain).await.is_err() {
        eprintln!("Internal DNS still has pending replies after {DRAIN_TIMEOUT:?}");
    }
    Ok(())
}

pub(super) fn nameservers_from_resolv_conf(text: &str, listen: Ipv4Addr) -> Vec<SocketAddr> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            if words.next() != Some("nameserver") {
                return None;
            }
            let ip: IpAddr = words.next()?.parse().ok()?;
            (ip != IpAddr::V4(listen)).then_some(SocketAddr::new(ip, PORT))
        })
        .collect()
}

async fn forward_udp(request: &[u8], upstream: SocketAddr) -> io::Result<Message> {
    let bind = if upstream.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = UdpSocket::bind(bind).await?;
    socket.connect(upstream).await?;
    socket.send(request).await?;
    let mut response = vec![0; u16::MAX as usize];
    let length = socket.recv(&mut response).await?;
    response.truncate(length);
    decode_message(&response)
}

async fn forward_tcp(request: &[u8], upstream: SocketAddr) -> io::Result<Message> {
    let mut stream = TcpStream::connect(upstream).await?;
    write_frame(&mut stream, request).await?;
    decode_message(&read_frame(&mut stream).await?)
}

async fn read_frame(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let length = stream.read_u16().await?;
    let mut packet = vec![0; usize::from(length)];
    stream.read_exact(&mut packet).await?;
    Ok(packet)
}

async fn write_frame(stream: &mut TcpStream, packet: &[u8]) -> io::Result<()> {
    let length = u16::try_from(packet.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "oversize TCP DNS message"))?;
    stream.write_u16(length).await?;
    stream.write_all(packet).await
}

fn decode_message(bytes: &[u8]) -> io::Result<Message> {
    Message::from_vec(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}
