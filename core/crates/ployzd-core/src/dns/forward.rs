//! Internal DNS on the wire: the request handler, forwarding of every other name to
//! the upstream resolvers, and the loaded-generation evidence ployzd reads back.

use std::{
    fs, io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use async_trait::async_trait;
use hickory_server::proto::{
    op::{Edns, Header, HeaderCounts, Message, Metadata, Query, ResponseCode},
    rr::{DNSClass, Name, RData, Record, RecordType, rdata::TXT},
    serialize::binary::BinEncoder,
};
use hickory_server::{
    net::{runtime::Time, xfer::Protocol},
    server::{Request, RequestHandler, ResponseHandler, ResponseInfo},
    zone_handler::MessageResponseBuilder,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
};

use ployz_core::MachineId;

use super::{
    PORT,
    projection::{Answers, ResponsePlan},
    publication::Binding,
};

const FORWARD_TIMEOUT: Duration = Duration::from_secs(3);

/// A CHAOS-class TXT name whose answer is the installation and generation the
/// helper serves, read from the listener containers use, so ployzd sees what is
/// actually loaded rather than what it wrote.
const EVIDENCE: &str = "loaded.ployz-dns.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
    inode: u64,
}

impl FileStamp {
    /// `None` when the file can't be stat'ed, such as when it is absent.
    pub(super) fn of(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        Some(Self {
            modified: metadata.modified().ok(),
            len: metadata.len(),
            inode: metadata.ino(),
        })
    }
}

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

pub(super) struct Handler {
    answers: Answers,
    upstreams: Upstreams,
}

impl Handler {
    pub(super) fn new(answers: Answers, upstreams: Upstreams) -> Self {
        Self { answers, upstreams }
    }
}

#[async_trait]
impl RequestHandler for Handler {
    async fn handle_request<R: ResponseHandler, T: Time>(
        &self,
        request: &Request,
        mut response_handle: R,
    ) -> ResponseInfo {
        let Ok(info) = request.request_info() else {
            return send_error(request, response_handle, ResponseCode::FormErr).await;
        };
        let query = info.query.original();
        let (code, answers) = if query.query_class() == DNSClass::CH {
            evidence(query, self.answers.served())
        } else {
            match self
                .answers
                .settled_plan(query.name(), query.query_type(), info.src.ip())
                .await
            {
                ResponsePlan::Internal { code, answers } => (code, answers),
                // No projection named the caller within CALLER_WAIT.
                ResponsePlan::UnknownCaller => (ResponseCode::NXDomain, Vec::new()),
                ResponsePlan::Forward => return self.forwarded(request, response_handle).await,
            }
        };
        let mut metadata = Metadata::response_from_request(&request.metadata);
        metadata.authoritative = true;
        metadata.recursion_available = true;
        metadata.response_code = code;
        let edns = request.edns.as_ref();
        let (answers, truncated) = fit_udp_answers(request, &metadata, edns, &answers);
        metadata.truncation = truncated;
        let response = MessageResponseBuilder::new(&request.queries, edns).build(
            metadata,
            answers.iter(),
            [].iter(),
            [].iter(),
            [].iter(),
        );
        response_handle
            .send_response(response)
            .await
            .unwrap_or_else(|_| failed_response(request, ResponseCode::ServFail))
    }
}

impl Handler {
    async fn forwarded<R: ResponseHandler>(
        &self,
        request: &Request,
        mut response_handle: R,
    ) -> ResponseInfo {
        match self.forward(request).await {
            Ok(message) => {
                let mut builder = MessageResponseBuilder::from_message_request(request);
                if let Some(edns) = message.edns.as_ref() {
                    builder.edns(edns);
                }
                let response = builder.build(
                    message.metadata,
                    message.answers.iter(),
                    message.authorities.iter(),
                    [].iter(),
                    message.additionals.iter(),
                );
                response_handle
                    .send_response(response)
                    .await
                    .unwrap_or_else(|_| failed_response(request, ResponseCode::ServFail))
            }
            Err(error) => {
                eprintln!(
                    "failed to forward DNS query: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                send_error(request, response_handle, ResponseCode::ServFail).await
            }
        }
    }

    async fn forward(&self, request: &Request) -> io::Result<Message> {
        let mut last_error = io::Error::other("no upstream DNS servers configured");
        for upstream in self.upstreams.snapshot() {
            let result = tokio::time::timeout(FORWARD_TIMEOUT, async {
                match request.protocol() {
                    Protocol::Udp => forward_udp(request.as_slice(), upstream).await,
                    Protocol::Tcp => forward_tcp(request.as_slice(), upstream).await,
                    protocol => Err(io::Error::other(format!(
                        "unsupported forwarding transport {protocol}"
                    ))),
                }
            })
            .await;
            match result {
                Ok(Ok(message)) => return Ok(message),
                Ok(Err(error)) => last_error = error,
                Err(_) => {
                    last_error = io::Error::new(io::ErrorKind::TimedOut, "DNS upstream timed out")
                }
            }
        }
        Err(last_error)
    }
}

fn evidence(query: &Query, served: Option<(Binding, u64)>) -> (ResponseCode, Vec<Record>) {
    let asks = Name::from_ascii(EVIDENCE)
        .is_ok_and(|name| query.query_type() == RecordType::TXT && name == *query.name());
    match (asks, served) {
        (false, _) => (ResponseCode::Refused, Vec::new()),
        (true, None) => (ResponseCode::NXDomain, Vec::new()),
        (true, Some((binding, generation))) => {
            let text = format!("{} {} {generation}", binding.machine, binding.subnet);
            let mut record =
                Record::from_rdata(query.name().clone(), 0, RData::TXT(TXT::new(vec![text])));
            record.dns_class = DNSClass::CH;
            (ResponseCode::NoError, vec![record])
        }
    }
}

/// The installation and generation the helper listening on `listen` serves.
/// `None` when it is unreachable, silent past `bound`, or has loaded nothing.
pub(super) async fn served_at(listen: SocketAddr, bound: Duration) -> Option<(Binding, u64)> {
    let mut query = Query::query(Name::from_ascii(EVIDENCE).ok()?, RecordType::TXT);
    query.set_query_class(DNSClass::CH);
    let mut message = Message::query();
    message.metadata.id = fastrand::u16(..);
    message.add_query(query);
    let request = message.to_vec().ok()?;
    let response = tokio::time::timeout(bound, forward_udp(&request, listen))
        .await
        .ok()?
        .ok()?;
    if response.metadata.id != message.metadata.id {
        return None;
    }
    let RData::TXT(txt) = &response.answers.first()?.data else {
        return None;
    };
    let text = String::from_utf8(txt.txt_data.first()?.to_vec()).ok()?;
    let mut words = text.split_whitespace();
    let binding = Binding {
        machine: MachineId::parse(words.next()?).ok()?,
        subnet: words.next()?.parse().ok()?,
    };
    let generation = words.next()?.parse().ok()?;
    words.next().is_none().then_some((binding, generation))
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
    let length = u16::try_from(request.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "DNS request exceeds TCP framing",
        )
    })?;
    let mut stream = TcpStream::connect(upstream).await?;
    stream.write_u16(length).await?;
    stream.write_all(request).await?;
    let length = stream.read_u16().await?;
    let mut response = vec![0; usize::from(length)];
    stream.read_exact(&mut response).await?;
    decode_message(&response)
}

fn decode_message(bytes: &[u8]) -> io::Result<Message> {
    Message::from_vec(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

// Hickory encodes UDP with no response EDNS at 4096 bytes, so TC never fires
// for a classic 512-byte client. Probe at request.max_payload() first.
fn fit_udp_answers<'a>(
    request: &Request,
    metadata: &Metadata,
    edns: Option<&Edns>,
    answers: &'a [Record],
) -> (&'a [Record], bool) {
    if request.protocol() != Protocol::Udp {
        return (answers, false);
    }
    let mut bytes = Vec::new();
    let mut encoder = BinEncoder::new(&mut bytes);
    encoder.set_max_size(request.max_payload());
    let Ok(info) = MessageResponseBuilder::new(&request.queries, edns)
        .build(*metadata, answers.iter(), [].iter(), [].iter(), [].iter())
        .destructive_emit(&mut encoder)
    else {
        return (&[], true);
    };
    let n = usize::from(info.counts().answers).min(answers.len());
    (answers.get(..n).unwrap_or(&[]), info.truncation)
}

async fn send_error<R: ResponseHandler>(
    request: &Request,
    mut response_handle: R,
    code: ResponseCode,
) -> ResponseInfo {
    let response =
        MessageResponseBuilder::from_message_request(request).error_msg(&request.metadata, code);
    response_handle
        .send_response(response)
        .await
        .unwrap_or_else(|_| failed_response(request, code))
}

fn failed_response(request: &Request, code: ResponseCode) -> ResponseInfo {
    let mut metadata = Metadata::response_from_request(&request.metadata);
    metadata.response_code = code;
    Header {
        metadata,
        counts: HeaderCounts::default(),
    }
    .into()
}
