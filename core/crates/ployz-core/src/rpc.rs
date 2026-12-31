use crate::ContainerDetails;
use crate::{
    ClosePreviewRequest, EmptyTrashRequest, InspectVolumeCopyRequest, ListPreviewsRequest,
    ListTrashRequest, PreviewClosed, PreviewsHeld, RestoreTrashIntoRequest, RestoreTrashRequest,
    RuntimeChangesRequest, SeedCopyRequest, SeedVolumeRequest, SetVolumeSizeReply,
    SetVolumeSizeRequest, StorageCapacity, TrashEmptied, TrashList, TrashRestored,
    TrashRestoredInto, VolumeCopyView,
    metrics::{MetricsLiveReply, MetricsLiveRequest},
    mirror::{
        ListSnapshotsRequest, SnapshotVolumeRequest, VolumeMirrors, VolumeSnapshotTaken,
        VolumeSnapshots,
    },
};

use crate::rpc_error::*;

mod backup;
mod build_grant;
mod catalog;
#[cfg(test)]
mod catalog_tests;
mod container;
mod deploy_lease;
mod enrollment;
mod image;
mod ingress;
mod inspect;
mod logs;
mod machine;
mod management;
mod mirror;
mod peer_specs;
mod progress;
mod rule_runner;
mod rules;
mod sealing;
mod sealing_recovery;
mod upgrade;
mod versions;
mod volume;
pub use backup::*;
pub use build_grant::*;
pub use catalog::*;
pub use container::*;
pub use deploy_lease::*;
pub use enrollment::*;
pub use image::*;
pub use ingress::*;
pub use inspect::*;
pub use logs::*;
pub use machine::*;
pub use management::*;
pub use mirror::*;
pub use peer_specs::*;
pub use progress::*;
pub use rule_runner::*;
pub use rules::*;
pub use sealing::*;
pub use sealing_recovery::*;
pub use upgrade::*;
pub use versions::*;
pub use volume::*;

use prost::Message;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
use serde_json::Value;

/// The Machine RPC major. Every `RpcRequest` and `RpcResponse` envelope
/// carries it, and decoding an envelope refuses another major.
pub const PROTOCOL_MAJOR: u32 = 2;

/// When a Machine includes a catalogued capability in `describe_contract`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapabilityAdvertisement {
    Always,
    Container,
    Cluster,
}

/// What a Management Client may call on a Machine. A connection is `Full` only when its key
/// is a full CLI key the Machine trusts now: an accepted slot whose label is the
/// [`DeviceCode`](crate::DeviceCode) label of the key it holds, and that no CI or agent
/// grant holds. `cloud`, every `cli-*` slot Cloud minted, a pending key and any other label
/// are `Operator`. A browser or visitor key a person approved holds the scope its approval
/// names until it expires. The local socket is `Full`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum ManagementScope {
    /// Reads state, logs masked as an Operator's, and changes nothing.
    ReadOnly,
    /// Drives Deploys and reads state, but never execs into a container, opens a
    /// tunnel, or reads back an env value the Machine opened from Sealed ciphertext.
    Operator,
    Full,
}

impl From<crate::authority::ClientScope> for ManagementScope {
    fn from(scope: crate::authority::ClientScope) -> Self {
        match scope {
            crate::authority::ClientScope::ReadOnly => Self::ReadOnly,
            crate::authority::ClientScope::Operator => Self::Operator,
        }
    }
}

/// The only protobuf-shaped value understood by tonic and the transparent proxy.
#[derive(Clone, PartialEq, Message)]
pub struct OpaquePayload {
    #[prost(bytes = "vec", tag = "1")]
    pub json: Vec<u8>,
}

/// Generated tonic client and server for the shared Machine service. On `wasm32` it holds
/// only the client.
#[expect(
    clippy::allow_attributes_without_reason,
    reason = "tonic writes its own allows"
)]
#[cfg_attr(
    not(target_arch = "wasm32"),
    expect(
        clippy::allow_attributes,
        reason = "tonic's server writes its own allows"
    )
)]
pub mod transport {
    include!(concat!(env!("OUT_DIR"), "/ployz.rpc.v2.MachineRpc.rs"));
}

pub use transport::machine_rpc_client::MachineRpcClient;
#[cfg(not(target_arch = "wasm32"))]
pub use transport::{machine_rpc_server::MachineRpc, machine_rpc_server::MachineRpcServer};

/// The HTTP/2 window each Machine RPC call advertises, at both ends. A keepalive ping
/// or its answer waits behind a call's unread bytes on a slow link, so one call survives
/// a link down to this over the client's keepalive timeout: about 17 KB/s. It also caps
/// one call's throughput at this per round trip: about 80 Mbit/s at 100 ms.
pub const RPC_STREAM_WINDOW_BYTES: u32 = 1024 * 1024;

/// The HTTP/2 window a whole Machine RPC connection advertises, at both ends. A call its
/// reader left unread, such as a paused `logs -f`, holds its stream window of this until
/// read, so it must be larger: three paused calls fit and the next call still gets
/// through. Calls moving data at once queue up to this ahead of a ping, so together they
/// survive a link down to about 70 KB/s.
pub const RPC_CONNECTION_WINDOW_BYTES: u32 = 4 * 1024 * 1024;

const _: () = assert!(RPC_STREAM_WINDOW_BYTES < RPC_CONNECTION_WINDOW_BYTES);

impl OpaquePayload {
    #[must_use]
    pub fn new(json: Vec<u8>) -> Self {
        Self { json }
    }

    pub fn from_json<T: Serialize>(value: &T) -> Result<Self, CodecError> {
        serde_json::to_vec(value)
            .map(Self::new)
            .map_err(CodecError::EncodeJson)
    }

    pub fn decode_json<T: DeserializeOwned>(&self) -> Result<T, CodecError> {
        serde_json::from_slice(&self.json).map_err(CodecError::DecodeJson)
    }

    pub fn asking_progress(&self) -> Result<Self, CodecError> {
        let mut request: serde_json::Map<String, serde_json::Value> = self.decode_json()?;
        request.insert("progress".into(), serde_json::Value::Bool(true));
        Self::from_json(&request)
    }

    #[must_use]
    pub fn asks_progress(&self) -> bool {
        #[derive(Deserialize)]
        struct Asked {
            #[serde(default)]
            progress: bool,
        }
        self.decode_json::<Asked>()
            .is_ok_and(|asked| asked.progress)
    }

    /// Return the command after checking the protocol major, even for an unknown command.
    pub fn checked_command(&self) -> Result<String, CodecError> {
        let header: RequestHeader = self.decode_json()?;
        validate_protocol_major(header.protocol_major)?;
        Ok(header.command)
    }

    pub fn decode_request(&self) -> Result<RpcRequest, CodecError> {
        let command = self.checked_command()?;
        if !is_request_command(&command) {
            return Err(CodecError::UnsupportedCommand(command));
        }
        self.decode_json()
    }

    pub fn decode_response(&self) -> Result<RpcResponse, CodecError> {
        let response: RpcResponse = self.decode_json()?;
        validate_protocol_major(response.protocol_major)?;
        Ok(response)
    }
}

fn validate_protocol_major(requested: u32) -> Result<(), CodecError> {
    if requested == PROTOCOL_MAJOR {
        Ok(())
    } else {
        Err(CodecError::UnsupportedProtocolMajor {
            requested,
            supported: PROTOCOL_MAJOR,
        })
    }
}

macro_rules! define_request_body {
    (
        package $package:literal
        unary { $($unary_variant:ident: ($unary_method:ident, $unary_request:ty, $unary_response:ty, $unary_capability:ident, $unary_capability_name:literal, $unary_advertisement:ident, $unary_scope:ident, $unary_resend:ident $(($unary_key:literal))?, $unary_answer:ident $(, $($unary_more:tt)*)?),)+ }
        progress_streaming { $($progress_variant:ident: ($progress_method:ident, $progress_request:ty, $progress_response:ty, $progress_capability:ident, $progress_capability_name:literal, $progress_advertisement:ident, $progress_scope:ident, $progress_resend:ident $(($progress_key:literal))? $(, $($progress_more:tt)*)?),)+ }
        server_streaming { $($stream_variant:ident: ($stream_method:ident, $stream_request:ty, $stream_capability:ident, $stream_capability_name:literal, $stream_advertisement:ident, $stream_scope:ident $(, $($stream_more:tt)*)?),)+ }
        bidi_streaming { $($bidi_variant:ident: ($bidi_method:ident, $bidi_capability:ident, $bidi_capability_name:literal, $bidi_advertisement:ident, $bidi_scope:ident $(, $($bidi_more:tt)*)?),)+ }
        capabilities { $($(#[$extra_meta:meta])* $extra_capability:ident: ($extra_capability_name:literal, $extra_advertisement:ident),)+ }
    ) => {
        /// Prefix shared by all methods on this service, including newer ones.
        pub const MACHINE_RPC_PREFIX: &str = concat!("/", $package, ".MachineRpc/");

        /// Commands are closed and own their typed payloads.
        ///
        /// The catalog stores caller-facing request types unboxed so
        /// `Rpc::Request` is the payload. That makes a few variants large.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case", tag = "command", content = "payload")]
        pub enum RpcRequestBody {
            $($unary_variant($unary_request),)+
            $($progress_variant($progress_request),)+
            $($stream_variant($stream_request),)+
        }

        /// One marker type per catalog row. Callers construct with
        /// `op::ListMachines::into_request(request)` and select unary RPCs at a
        /// type level with `client.call::<op::ListMachines>(request, target)`.
        pub mod op {
            $(
                #[doc = concat!("The `", stringify!($unary_method), "` RPC.")]
                pub struct $unary_variant;
            )+
            $(
                #[doc = concat!("The `", stringify!($progress_method), "` RPC, answered after its progress.")]
                pub struct $progress_variant;
            )+
            $(
                #[doc = concat!("The `", stringify!($stream_method), "` RPC.")]
                pub struct $stream_variant;
            )+
            $(
                #[doc = concat!("The `", stringify!($bidi_method), "` stream.")]
                pub struct $bidi_variant;
            )+
        }

        $(
            impl op::$bidi_variant {
                pub const PATH: &'static str = concat!("/", $package, ".MachineRpc/", stringify!($bidi_variant));
            }
        )+

        $(
            impl op::$unary_variant {
                pub fn into_request(request: $unary_request) -> RpcRequest {
                    RpcRequestBody::$unary_variant(request).into()
                }
            }

            impl Rpc for op::$unary_variant {
                type Request = $unary_request;
                type Response = $unary_response;

                const PATH: &'static str = concat!("/", $package, ".MachineRpc/", stringify!($unary_variant));
                type ResendKind = resend::$unary_resend;
                type AnswerKind = answer::$unary_answer;

                fn into_request(request: Self::Request) -> RpcRequest {
                    op::$unary_variant::into_request(request)
                }

                fn from_request_body(body: RpcRequestBody) -> Result<Self::Request, CodecError> {
                    match body {
                        RpcRequestBody::$unary_variant(request) => Ok(request),
                        other => Err(CodecError::UnexpectedRequest {
                            expected: stringify!($unary_method),
                            actual: other.command().to_owned(),
                        }),
                    }
                }

                fn from_body(body: RpcResponseBody) -> Result<Self::Response, CodecError> {
                    <$unary_response as FromResponseBody>::from_body(body)
                }
            }
        )+
        $(
            impl op::$progress_variant {
                pub fn into_request(request: $progress_request) -> RpcRequest {
                    RpcRequestBody::$progress_variant(request).into()
                }
            }

            impl Rpc for op::$progress_variant {
                type Request = $progress_request;
                type Response = $progress_response;

                const PATH: &'static str = concat!("/", $package, ".MachineRpc/", stringify!($progress_variant));
                type ResendKind = resend::$progress_resend;
                type AnswerKind = answer::Grows;

                fn into_request(request: Self::Request) -> RpcRequest {
                    op::$progress_variant::into_request(request)
                }

                fn from_request_body(body: RpcRequestBody) -> Result<Self::Request, CodecError> {
                    match body {
                        RpcRequestBody::$progress_variant(request) => Ok(request),
                        other => Err(CodecError::UnexpectedRequest {
                            expected: stringify!($progress_method),
                            actual: other.command().to_owned(),
                        }),
                    }
                }

                fn from_body(body: RpcResponseBody) -> Result<Self::Response, CodecError> {
                    <$progress_response as FromResponseBody>::from_body(body)
                }
            }
        )+
        $(
            impl op::$stream_variant {
                pub const PATH: &'static str = concat!("/", $package, ".MachineRpc/", stringify!($stream_variant));

                pub fn into_request(request: $stream_request) -> RpcRequest {
                    RpcRequestBody::$stream_variant(request).into()
                }

                pub fn from_request_body(
                    body: RpcRequestBody,
                ) -> Result<$stream_request, CodecError> {
                    match body {
                        RpcRequestBody::$stream_variant(request) => Ok(request),
                        other => Err(CodecError::UnexpectedRequest {
                            expected: stringify!($stream_method),
                            actual: other.command().to_owned(),
                        }),
                    }
                }
            }
        )+

        /// Where a request command is dispatched, read from its name alone, for a client
        /// that passes payloads through without decoding them.
        #[must_use]
        pub fn command_path(command: &str) -> Option<CommandPath> {
            match command {
                $(stringify!($unary_method) => Some(CommandPath::AnsweredOnce(<op::$unary_variant as Rpc>::PATH)),)+
                $(stringify!($progress_method) => Some(CommandPath::AnsweredOnce(<op::$progress_variant as Rpc>::PATH)),)+
                $(stringify!($stream_method) => Some(CommandPath::Streamed(op::$stream_variant::PATH)),)+
                _ => None,
            }
        }

        impl RpcRequestBody {
            #[must_use]
            pub fn command(&self) -> &'static str {
                match self {
                    $(Self::$unary_variant(_) => stringify!($unary_method),)+
                    $(Self::$progress_variant(_) => stringify!($progress_method),)+
                    $(Self::$stream_variant(_) => stringify!($stream_method),)+
                }
            }

            #[must_use]
            pub fn answered_once_path(&self) -> Option<&'static str> {
                match self {
                    $(Self::$unary_variant(_) => Some(<op::$unary_variant as Rpc>::PATH),)+
                    $(Self::$progress_variant(_) => Some(<op::$progress_variant as Rpc>::PATH),)+
                    $(Self::$stream_variant(_) => None,)+
                }
            }
        }
    };
}

/// The gRPC path of a request command, by how the Machine answers it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandPath {
    AnsweredOnce(&'static str),
    Streamed(&'static str),
}

/// One Machine RPC answered once, unary or progress, generated from the catalog. The associated `Response` is the
/// envelope that RPC resolves to, so a request paired with the wrong response is a
/// compile error rather than a runtime `UnexpectedResponse`.
pub trait Rpc {
    type Request;
    type Response;

    /// The fully qualified gRPC path this RPC is dispatched on.
    const PATH: &'static str;

    /// How the Machine tells a resend of this RPC from a new request, as its catalog row
    /// declares it: a [`resend`] type, for a caller's bound to name.
    type ResendKind;

    /// Whether the work behind the answer grows with what the user keeps, as the catalog row
    /// declares it: an [`answer`] type. A progress route's always does.
    type AnswerKind;

    fn into_request(request: Self::Request) -> RpcRequest;

    fn from_request_body(body: RpcRequestBody) -> Result<Self::Request, CodecError>;

    /// Lift this RPC's envelope out of a decoded body. Prefer [`RpcResponse::decode`],
    /// which checks the protocol major first.
    fn from_body(body: RpcResponseBody) -> Result<Self::Response, CodecError>;
}

crate::rpc_catalog!(define_request_body);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcRequest {
    pub protocol_major: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub progress: bool,
    #[serde(flatten)]
    pub body: RpcRequestBody,
}

/// Every request carries the protocol major this build speaks; constructors cannot forget it.
impl From<RpcRequestBody> for RpcRequest {
    fn from(body: RpcRequestBody) -> Self {
        Self {
            protocol_major: PROTOCOL_MAJOR,
            progress: false,
            body,
        }
    }
}

impl RpcRequest {
    pub fn encode(&self) -> Result<OpaquePayload, CodecError> {
        OpaquePayload::from_json(self)
    }
}

#[derive(Deserialize)]
struct RequestHeader {
    protocol_major: u32,
    command: String,
}

/// Envelope identity: one row is the wire kind and the payload stored in that
/// variant. Callers lift with [`RpcResponse::decode`] and read fields on the envelope.
trait FromResponseBody: Sized {
    fn from_body(body: RpcResponseBody) -> Result<Self, CodecError>;
}

macro_rules! define_responses {
    ($($variant:ident($payload:ty) => $wire:literal;)+) => {
        crate::value::open_string_enum!(ResponseKind, Unknown {
            $($variant => $wire),+
        });

        /// Known responses own typed payloads; future responses retain their raw value.
        ///
        /// Envelope identity stores `Rpc::Response` in the variant. Inspect
        /// payloads are large; boxing them would make `decode` return `Box<T>`.
        #[derive(Clone, Debug, PartialEq)]
        pub enum RpcResponseBody {
            $($variant($payload),)+
            Unknown { kind: String, payload: Value },
        }

        impl RpcResponseBody {
            #[must_use]
            pub fn kind(&self) -> ResponseKind {
                match self {
                    $(Self::$variant(_) => ResponseKind::$variant,)+
                    Self::Unknown { kind, .. } => ResponseKind::Unknown(kind.clone()),
                }
            }

            fn encode_payload(&self) -> Result<Value, serde_json::Error> {
                match self {
                    $(Self::$variant(payload) => serde_json::to_value(payload),)+
                    Self::Unknown { payload, .. } => Ok(payload.clone()),
                }
            }

            fn decode_payload(kind: ResponseKind, payload: Value) -> Result<Self, serde_json::Error> {
                match kind {
                    $(ResponseKind::$variant => serde_json::from_value(payload).map(Self::$variant),)+
                    ResponseKind::Unknown(kind) => Ok(Self::Unknown { kind, payload }),
                }
            }
        }

        $(
            impl FromResponseBody for $payload {
                fn from_body(body: RpcResponseBody) -> Result<Self, CodecError> {
                    match body {
                        RpcResponseBody::$variant(payload) => Ok(payload),
                        other => Err(CodecError::UnexpectedResponse {
                            expected: $wire,
                            actual: other.kind().as_str().to_owned(),
                        }),
                    }
                }
            }

            impl From<$payload> for RpcResponse {
                fn from(payload: $payload) -> Self {
                    RpcResponseBody::$variant(payload).into()
                }
            }
        )+
    };
}

define_responses! {
    ContractDescription(ContractDescription) => "contract_description";
    SetVolumeSizeReply(SetVolumeSizeReply) => "set_volume_size_reply";
    TrashList(TrashList) => "trash_list";
    TrashRestored(TrashRestored) => "trash_restored";
    TrashRestoredInto(TrashRestoredInto) => "trash_restored_into";
    TrashEmptied(TrashEmptied) => "trash_emptied";
    VolumeSnapshotTaken(VolumeSnapshotTaken) => "volume_snapshot_taken";
    VolumeSnapshots(VolumeSnapshots) => "volume_snapshots";
    VolumeMirrors(VolumeMirrors) => "volume_mirrors";
    PreviewClosed(PreviewClosed) => "preview_closed";
    PreviewsHeld(PreviewsHeld) => "previews_held";
    MachineDetails(MachineDetails) => "machine_details";
    Enrolled(Enrolled) => "enrolled";
    SealingKeyWrapped(SealingKeyWrapped) => "sealing_key_wrapped";
    SealingKeyRecovered(SealingKeyRecovered) => "sealing_key_recovered";
    WrapRecoveryCopyResponse(WrapRecoveryCopyResponse) => "sealing_key_copied";
    Registered(Registered) => "registered";
    SetManagementClientResponse(SetManagementClientResponse) => "management_client_set";
    DeviceSet(DeviceSet) => "device_set";
    VersionsForgotten(VersionsForgotten) => "versions_forgotten";
    PendingJoins(PendingJoins) => "pending_joins";
    JoinApproved(JoinApproved) => "join_approved";
    JoinConfirmed(JoinConfirmed) => "join_confirmed";
    PushTargetSet(PushTargetSet) => "push_target_set";
    EndpointSelected(EndpointSelected) => "endpoint_selected";
    MachineList(MachineList) => "machine_list";
    ClusterProven(ClusterProven) => "cluster_proven";
    ContainerList(ContainerList) => "container_list";
    ContainerDetails(ContainerDetails) => "container_details";
    EnsuredContainer(EnsuredContainer) => "ensured_container";
    ContainerAdmitted(ContainerAdmitted) => "container_admitted";
    StorageCapacity(crate::StorageCapacity) => "storage_capacity";
    PreparedVolumes(PreparedVolumes) => "prepared_volumes";
    VolumeInventory(VolumeInventory) => "volume_inventory";
    VolumeRemoved(VolumeRemoved) => "volume_removed";
    KeptVolumes(KeptVolumes) => "kept_volumes";
    KeptVolumesRemoved(KeptVolumesRemoved) => "kept_volumes_removed";
    ContainerLimitsUpdated(ContainerLimitsUpdated) => "container_limits_updated";
    ContainerPlacementUpdated(ContainerPlacementUpdated) => "container_placement_updated";
    VolumeCopyView(crate::VolumeCopyView) => "volume_copy_view";
    MachineImages(MachineImages) => "machine_images";
    ImageIngestOpened(ImageIngestOpened) => "image_ingest_opened";
    ImagePulled(ImagePulled) => "image_pulled";
    PeerPullSent(PeerPullSent) => "peer_pull_sent";
    ImagesRemoved(ImagesRemoved) => "images_removed";
    BuildGrantMinted(BuildGrantMinted) => "build_grant_minted";
    BuildGrantInspected(BuildGrantInspected) => "build_grant_inspected";
    DeployLeaseAcquired(DeployLeaseAcquired) => "deploy_lease_acquired";
    DeployLeaseRenewed(DeployLeaseRenewed) => "deploy_lease_renewed";
    DeployLeaseReleased(DeployLeaseReleased) => "deploy_lease_released";
    DeployLeaseBroken(DeployLeaseBroken) => "deploy_lease_broken";
    ServiceVersions(ServiceVersions) => "service_versions";
    VersionsRecalled(VersionsRecalled) => "versions_recalled";
    VersionsApplied(VersionsApplied) => "versions_applied";
    DeployHistory(DeployHistory) => "deploy_history";
    PeerSpecs(PeerSpecs) => "peer_specs";
    PeerSpecsDropped(PeerSpecsDropped) => "peer_specs_dropped";
    HeldRules(HeldRules) => "held_rules";
    RuleHeld(RuleHeld) => "rule_held";
    RuleCopyFound(RuleCopyFound) => "rule_copy_found";
    CertificateMaterialPublished(CertificateMaterialPublished) => "certificate_material_published";
    LiveRoutesRead(LiveRoutesRead) => "live_routes_read";
    RoutedAddresses(RoutedAddresses) => "routed_addresses";
    RoutedCopies(RoutedCopies) => "routed_copies";
    IngressDoorsSet(IngressDoorsSet) => "ingress_doors_set";
    PrivateAccessSet(PrivateAccessSet) => "private_access_set";
    BackupBucketSet(BackupBucketSet) => "backup_bucket_set";
    BackupsChanged(BackupsChanged) => "backups_changed";
    BackupNowDone(BackupNowDone) => "backup_now_done";
    KeyCopyKept(KeyCopyKept) => "key_copy_kept";
    BucketKeyCopyRead(BucketKeyCopyRead) => "bucket_key_copy_read";
    BucketRecordRead(BucketRecordRead) => "bucket_record_read";
    ClusterBackups(ClusterBackups) => "cluster_backups";
    ClusterNamed(ClusterNamed) => "cluster_named";
    ClusterDoorsDeclared(ClusterDoorsDeclared) => "cluster_doors_declared";
    RegistryLoginSet(RegistryLoginSet) => "registry_login_set";
    RegistryLogins(RegistryLogins) => "registry_logins";
    ImageResolved(ImageResolved) => "image_resolved";
    MachineUpdated(MachineUpdated) => "machine_updated";
    MachineUpgradeAttempt(MachineUpgradeAttempt) => "machine_upgrade_attempt";
    SealingKeyHeld(SealingKeyHeld) => "sealing_key_held";
    SealingKeyShared(SealingKeyShared) => "sealing_key_shared";
    Left(Left) => "left";
    Forgotten(Forgotten) => "forgotten";
    MetricsLiveReply(MetricsLiveReply) => "metrics_live";
    HandoffsRestored(HandoffsRestored) => "handoffs_restored";
    Error(RpcError) => "error";
}

#[derive(Clone, Debug, PartialEq)]
pub struct RpcResponse {
    pub protocol_major: u32,
    pub body: RpcResponseBody,
}

/// Every response carries the protocol major this build speaks; constructors cannot forget it.
impl From<RpcResponseBody> for RpcResponse {
    fn from(body: RpcResponseBody) -> Self {
        Self {
            protocol_major: PROTOCOL_MAJOR,
            body,
        }
    }
}

impl RpcResponse {
    #[must_use]
    pub fn kind(&self) -> ResponseKind {
        self.body.kind()
    }

    pub fn encode(&self) -> Result<OpaquePayload, CodecError> {
        OpaquePayload::from_json(self)
    }

    /// Lift this RPC's envelope out of the response, validating the protocol major first.
    pub fn decode<T: Rpc>(self) -> Result<T::Response, CodecError> {
        validate_protocol_major(self.protocol_major)?;
        T::from_body(self.body)
    }
}

#[derive(Serialize, Deserialize)]
struct WireResponse {
    protocol_major: u32,
    kind: ResponseKind,
    #[serde(default)]
    payload: Value,
}

impl Serialize for RpcResponse {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let payload = self
            .body
            .encode_payload()
            .map_err(serde::ser::Error::custom)?;
        WireResponse {
            protocol_major: self.protocol_major,
            kind: self.kind(),
            payload,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RpcResponse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = WireResponse::deserialize(deserializer)?;
        let body = RpcResponseBody::decode_payload(wire.kind, wire.payload)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            protocol_major: wire.protocol_major,
            body,
        })
    }
}

#[cfg(test)]
mod set_management_client_wire {
    use super::*;
    use crate::{
        AdvertisedEndpoint, Machine, MachineId, MachineName, ManagementCapability,
        ManagementClientLabel, WireGuardPublicKey,
    };
    use serde_json::json;

    fn machine() -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::parse("a".repeat(32)).unwrap(),
            name: MachineName::parse("first").unwrap(),
            subnet: crate::MachineSubnet::parse("10.210.0.0/24").unwrap(),
            public_key: WireGuardPublicKey([1; 32]),
            waypost_key: crate::WaypostPublicKey([8; 32]),
            public_ip: None,
            advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse().unwrap())],
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }

    fn label(value: &str) -> ManagementClientLabel {
        ManagementClientLabel::parse(value).unwrap()
    }

    #[test]
    fn labelled_updates_round_trip_without_a_secret() {
        for (value, expected) in [
            (
                json!({ "kind": "clear", "label": "cloud" }),
                SetManagementClientRequest::Clear {
                    label: label("cloud"),
                },
            ),
            (
                json!({ "kind": "set", "label": "cloud" }),
                SetManagementClientRequest::Set {
                    label: label("cloud"),
                },
            ),
        ] {
            let request =
                serde_json::from_value::<SetManagementClientRequest>(value.clone()).unwrap();
            assert_eq!(request, expected);
            assert_eq!(serde_json::to_value(&request).unwrap(), value);
        }
    }

    #[test]
    fn updates_require_a_known_case_a_valid_label_and_no_secret() {
        for value in [
            json!({}),
            json!({ "kind": "set" }),
            json!({ "kind": "clear" }),
            json!({ "kind": "unknown", "label": "cloud" }),
            json!({ "kind": "set", "label": "Cloud" }),
            json!({ "kind": "set", "label": "cloud", "secret": "private" }),
            json!({ "kind": "clear", "label": "cloud", "pairing": { "secret": "private" } }),
        ] {
            assert!(serde_json::from_value::<SetManagementClientRequest>(value).is_err());
        }
    }

    #[test]
    fn push_target_requests_carry_a_url_or_null_and_nothing_else() {
        let set = serde_json::from_value::<SetPushTargetRequest>(
            json!({ "url": "https://cloud.example/api/machines/aa/observe" }),
        )
        .unwrap();
        assert_eq!(
            set.url.map(String::from).as_deref(),
            Some("https://cloud.example/api/machines/aa/observe")
        );
        let clear = serde_json::from_value::<SetPushTargetRequest>(json!({ "url": null })).unwrap();
        assert_eq!(clear.url, None);
        for value in [
            json!({ "url": "not a url" }),
            json!({ "url": null, "token": "private" }),
        ] {
            assert!(serde_json::from_value::<SetPushTargetRequest>(value).is_err());
        }
    }

    #[test]
    fn enroll_names_its_role_and_carries_no_pairing() {
        let founder = serde_json::to_value(EnrollRequest {
            role: EnrollAs::Founder {
                name: MachineName::parse("first").unwrap(),
                cluster_network: "10.210.0.0/16".parse().unwrap(),
                initial_policy: Default::default(),
                public_ip: None,
                advertised_endpoints: machine().advertised_endpoints,
                grant: None,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .unwrap();
        let member = serde_json::to_value(EnrollRequest {
            role: EnrollAs::Member {
                pin: None,
                registration: Registered {
                    assigned_machine: machine(),
                    sealing_key: None,
                    devices: Vec::new(),
                    grants: Vec::new(),
                    restrictions: None,
                },
            },
            wireguard_mtu: Some(1380),
            pinned: Default::default(),
        })
        .unwrap();
        assert_eq!(founder.pointer("/as/kind"), Some(&json!("founder")));
        assert_eq!(member.pointer("/as/kind"), Some(&json!("member")));
        assert_eq!(member.get("wireguard_mtu"), Some(&json!(1380)));
        assert_eq!(
            member.pointer("/as/registration"),
            Some(&json!({"assigned_machine": machine()}))
        );
        for request in [founder, member] {
            assert!(request.get("cloud_pairing").is_none(), "{request}");
            assert!(!request.to_string().contains("secret"), "{request}");
        }
    }

    #[test]
    fn response_carries_optional_capability_without_debug_disclosure() {
        let capability =
            ManagementCapability::new(crate::ManagementIdentity::from_bytes([1; 32]), [2; 32]);
        let text = capability.to_secret_string();
        for (response, expected) in [
            (
                SetManagementClientResponse {
                    capability: Some(capability),
                },
                json!({ "capability": text }),
            ),
            (
                SetManagementClientResponse { capability: None },
                json!({ "capability": null }),
            ),
        ] {
            assert_eq!(serde_json::to_value(&response).unwrap(), expected);
            assert_eq!(
                serde_json::from_value::<SetManagementClientResponse>(expected).unwrap(),
                response
            );
            assert!(!format!("{response:?}").contains(&text[8..]));
        }
    }
}
