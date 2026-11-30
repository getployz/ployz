//! Image DTOs: listing, ingest, pull, prune and disk space.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::error::{RpcError, RpcErrorCode};
use super::evidence::{CodedRefusal, Evidence};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ListImagesRequest {
    #[serde(default)]
    pub reference: Option<String>,
    /// Inspect each listed image for [`ImageSummary::last_tagged`]; one Docker
    /// read per image, so only narrow listings should ask.
    #[serde(default)]
    pub last_tagged: bool,
}

/// Empty payload of the command that returns this Machine's image-ingest TCP destination.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct EnsureImageIngestRequest {}

/// Named failure in `RpcError.details.reason` when image ingest cannot be opened.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageIngestReason {
    NotParticipating,
    DockerUnavailable,
    UnsupportedContainerdStore,
    ContainerdSocketMissing,
    StartFailed,
}

impl ImageIngestReason {
    /// An RPC error that carries this reason in `details`.
    #[must_use]
    pub fn rpc_error(self, message: impl Into<String>) -> RpcError {
        RpcError::refused(&self, message)
    }
}

impl Evidence for ImageIngestReason {
    const KEY: Option<&'static str> = Some("reason");
}

impl CodedRefusal for ImageIngestReason {
    fn code(&self) -> RpcErrorCode {
        match self {
            Self::UnsupportedContainerdStore => RpcErrorCode::Unsupported,
            Self::StartFailed => RpcErrorCode::Internal,
            Self::NotParticipating | Self::DockerUnavailable | Self::ContainerdSocketMissing => {
                RpcErrorCode::Unavailable
            }
        }
    }
}

/// Management-plane TCP bind that accepts `docker push` and peer `docker pull`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImageIngestDestination {
    /// Machine management-plane address that owns the ingest endpoint.
    pub management_address: crate::ManagementAddress,
    /// Plain-HTTP OCI Distribution port on the management plane.
    pub port: u16,
}

/// Successful `EnsureImageIngest` payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImageIngestOpened {
    pub destination: ImageIngestDestination,
}

/// Pull one image from another Machine's image-ingest TCP destination.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PullImageFromMachineRequest {
    /// Select reference delivery or verified exact-content publication.
    pub pull: PeerImagePull,
    pub source: ImageIngestDestination,
    /// Platform the destination must receive, so a partial source cannot
    /// answer with an index whose selected variant it does not hold.
    pub platform: String,
    /// Names this pull for [`AwaitPeerPullSentRequest`]. A Machine without that route
    /// ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<crate::PeerPullId>,
}

/// Wait until the pull named `pull` on this Machine has received every layer from its
/// source, or has ended. Ends when the caller stops waiting.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AwaitPeerPullSentRequest {
    pub pull: crate::PeerPullId,
}

/// What the destination saw of a peer pull's transfer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "seen", rename_all = "snake_case")]
pub enum PeerPullSent {
    /// Docker on the destination reported every layer of the pulled manifest
    /// downloaded, or already held. The pull may still be writing it to disk, and may
    /// still fail.
    Sent,
    /// The pull ended before the destination saw that, whether it succeeded or failed.
    /// Claims nothing about what was sent.
    Unseen,
}

/// Whether peer delivery follows a reference or publishes a tag for exact content.
/// Strict by the Stable promise's security exception: the mode selects digest
/// verification, so a stray field must not blur reference into publication.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum PeerImagePull {
    /// Pull this reference; digest references receive a deterministic retention tag.
    Reference { image: String },
    /// Pull pinned content and publish `tag` only after verifying its digest.
    Publish {
        image: crate::ImageDigestReference,
        tag: String,
    },
}

impl PeerImagePull {
    /// The source reference to fetch.
    #[must_use]
    pub fn image(&self) -> &str {
        match self {
            Self::Reference { image } => image,
            Self::Publish { image, .. } => image.as_str(),
        }
    }

    /// The requested destination tag, if this delivery publishes one.
    #[must_use]
    pub fn tag(&self) -> Option<&str> {
        match self {
            Self::Reference { .. } => None,
            Self::Publish { tag, .. } => Some(tag),
        }
    }
}

/// Make one image present on this Machine as `policy` asks, pulling from its registry.
/// The image must be present afterwards, so `Never` fails for an absent image.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PullImageRequest {
    pub image: String,
    pub policy: crate::PullPolicy,
    /// Credentials for a private image; used for this pull only, never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_auth: Option<crate::RegistryAuth>,
    /// A login sealed for the image's registry; opened for this pull only, never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_login: Option<crate::SealedLogin>,
}

/// Make one image present on this Machine as `policy` asks, the way the caller's own
/// creation there will read it. An Operator's creation runs only what it pulled itself
/// from a public registry, so for an Operator this pulls with no login, records only the
/// image ID that pull placed and writes no name. A Full creation runs the tag by name, so
/// for a caller with Full access this is [`PullImageRequest`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PullFreeImageRequest {
    pub image: String,
    pub policy: crate::PullPolicy,
    /// Credentials for a private image, read only for a caller with Full access; used for
    /// this pull only, never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_auth: Option<crate::RegistryAuth>,
    /// A sealed login, which a free pull never opens: a Machine refuses the pull rather
    /// than drop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_login: Option<crate::SealedLogin>,
}

/// What a Server answers for each image a Free Build loaded: the image's ID, and a MAC
/// over it under a key every Server of the Cluster derives from its Sealing Key. Cloud
/// carries it to an unsigned creation, which then runs exactly that image, and can't make
/// one: a creation's Server refuses a receipt whose MAC doesn't hold under its own key.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct FreeReceipt {
    pub image: crate::ImageDigest,
    pub mac: FreeImageMac,
}

crate::value::hex_newtype!(
    /// HMAC-SHA256 over [`FreeReceipt::input`], under a key every Server of the Cluster
    /// derives from its Sealing Key and nothing else can.
    FreeImageMac, "free image MAC", 32, "", "64 lowercase hex digits"
);

impl FreeReceipt {
    /// The bytes a receipt is a MAC of: a fixed prefix and the image ID.
    #[must_use]
    pub fn input(image: &crate::ImageDigest) -> Vec<u8> {
        let mut input = crate::separation::FREE_IMAGE.to_vec();
        input.extend(image.as_str().as_bytes());
        input
    }
}

/// Successful `PullImage`, `PullFreeImage` and `PullImageFromMachine` payload.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImagePulled {
    /// The ports the image's config exposes, as Docker reports them. A Machine that
    /// doesn't report them sends none, which claims nothing about the image.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exposed_ports: Vec<ExposedPort>,
}

/// One port an image's config exposes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct ExposedPort {
    pub port: std::num::NonZeroU16,
    pub protocol: crate::TransportProtocol,
}

impl ExposedPort {
    /// Read one of Docker's exposed-port keys, such as `80/tcp`. Answers `None` for a
    /// protocol Ployz doesn't route (sctp) and for anything it can't read.
    #[must_use]
    pub fn from_docker(key: &str) -> Option<Self> {
        let (port, protocol) = key.split_once('/').unwrap_or((key, "tcp"));
        let protocol = match protocol {
            "tcp" => crate::TransportProtocol::Tcp,
            "udp" => crate::TransportProtocol::Udp,
            _ => return None,
        };
        Some(Self {
            port: port.parse().ok()?,
            protocol,
        })
    }
}

/// Remove the superseded build images of each repository from this Machine's store.
/// Repositories are Docker's short names, so a registry prefix stays. Never forced:
/// a reference whose image any Container uses is kept and reported in use.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PruneImagesRequest {
    pub repositories: Vec<String>,
}

/// One result per superseded reference found; empty in the steady state.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ImagesRemoved {
    pub results: Vec<ImageRemoval>,
}

/// What happened to one requested reference.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ImageRemoval {
    pub reference: String,
    pub outcome: ImageRemovalOutcome,
}

/// Per-reference removal result. Open: a status this build does not know decodes as
/// `unrecognized`, so a newer Machine never breaks an older client's whole report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ImageRemovalOutcome {
    /// The reference no longer exists on this Machine.
    Removed,
    /// A Container, running or not, uses the image; it was kept.
    InUse,
    /// The Machine had no such reference.
    NotFound,
    /// Docker refused for another reason; the reference may remain.
    Failed { message: String },
    /// A status introduced after this build.
    #[serde(other)]
    Unrecognized,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImageSummary {
    pub id: String,
    pub repo_tags: Vec<String>,
    pub created: i64,
    pub size: i64,
    pub containers: i64,
    pub platforms: Vec<String>,
    /// Unix seconds this Machine last tagged the image, when the listing asked.
    /// Unlike `created`, it differs between reproducible builds.
    #[serde(default)]
    pub last_tagged: Option<i64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MachineImages {
    pub containerd_store: bool,
    pub images: Vec<ImageSummary>,
    /// Docker-root filesystem space, when the Machine could read it.
    #[serde(default)]
    pub docker_root: Option<DiskSpace>,
}

/// One filesystem's size and free bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DiskSpace {
    pub total_bytes: u64,
    pub free_bytes: u64,
}
