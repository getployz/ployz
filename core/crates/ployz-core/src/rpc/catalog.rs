//! The Machine RPC catalog read as data: one [`RouteRow`] per route, in catalog order.

use std::collections::BTreeSet;

use super::{CapabilityAdvertisement, ManagementScope};
use crate::CapabilityName;

/// How a route moves messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteShape {
    Unary,
    /// Answered once, after the progress frames a server stream carries first.
    Progress,
    ServerStreaming,
    BidiStreaming,
}

/// How a Machine tells a resend of a route's request from a new request, which decides
/// whether a caller may send it again after a lost reply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resend {
    /// The route changes nothing.
    Read,
    /// The Machine dedupes by the caller-minted ID at this field path and answers a resend
    /// as it answered the first.
    Keyed(&'static str),
    /// The request names a state, and a resend sets that same state again.
    WantedState,
    /// An expect, gen or incarnation the Machine checks guards the change, so a resend
    /// after it landed is refused.
    CompareAndSet,
    /// Nothing tells a resend apart: it may do the work twice.
    Once,
}

/// [`Resend`] as types, one per variant, so a caller's bound can name what a route declares.
pub mod resend {
    #[derive(Clone, Copy, Debug)]
    pub struct Read;
    #[derive(Clone, Copy, Debug)]
    pub struct Keyed;
    #[derive(Clone, Copy, Debug)]
    pub struct WantedState;
    #[derive(Clone, Copy, Debug)]
    pub struct CompareAndSet;
    #[derive(Clone, Copy, Debug)]
    pub struct Once;
}

/// What the catalog names about one route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RouteRow {
    /// The fully qualified gRPC path the route is dispatched on.
    pub path: &'static str,
    /// The JSON `command` of the route's request. A bidi stream carries none.
    pub command: &'static str,
    pub capability: &'static str,
    pub advertisement: CapabilityAdvertisement,
    pub scope: ManagementScope,
    pub shape: RouteShape,
    pub resend: Resend,
}

macro_rules! define_capabilities {
    (
        package $package:literal
        unary { $($unary_variant:ident: ($unary_method:ident, $unary_request:ty, $unary_response:ty, $unary_capability:ident, $unary_capability_name:literal, $unary_advertisement:ident, $unary_scope:ident, $unary_resend:ident $(($unary_key:literal))? $(, $($unary_more:tt)*)?),)+ }
        progress_streaming { $($progress_variant:ident: ($progress_method:ident, $progress_request:ty, $progress_response:ty, $progress_capability:ident, $progress_capability_name:literal, $progress_advertisement:ident, $progress_scope:ident, $progress_resend:ident $(($progress_key:literal))? $(, $($progress_more:tt)*)?),)+ }
        server_streaming { $($stream_variant:ident: ($stream_method:ident, $stream_request:ty, $stream_capability:ident, $stream_capability_name:literal, $stream_advertisement:ident, $stream_scope:ident, $stream_resend:ident $(($stream_key:literal))? $(, $($stream_more:tt)*)?),)+ }
        bidi_streaming { $($bidi_variant:ident: ($bidi_method:ident, $bidi_capability:ident, $bidi_capability_name:literal, $bidi_advertisement:ident, $bidi_scope:ident, $bidi_resend:ident $(($bidi_key:literal))? $(, $($bidi_more:tt)*)?),)+ }
        capabilities { $($(#[$extra_meta:meta])* $extra_capability:ident: ($extra_capability_name:literal, $extra_advertisement:ident),)+ }
    ) => {
        $(pub const $unary_capability: &str = $unary_capability_name;)+
        $(pub const $progress_capability: &str = $progress_capability_name;)+
        $(pub const $stream_capability: &str = $stream_capability_name;)+
        $(pub const $bidi_capability: &str = $bidi_capability_name;)+
        $($(#[$extra_meta])* pub const $extra_capability: &str = $extra_capability_name;)+

        /// Every route, unary then progress then server-streaming then bidi, in catalog order.
        pub const ROUTES: &[RouteRow] = &[
            $(RouteRow {
                path: <crate::rpc::op::$unary_variant as crate::rpc::Rpc>::PATH,
                command: stringify!($unary_method),
                capability: $unary_capability,
                advertisement: CapabilityAdvertisement::$unary_advertisement,
                scope: ManagementScope::$unary_scope,
                resend: Resend::$unary_resend $(($unary_key))?,
                shape: RouteShape::Unary,
            },)+
            $(RouteRow {
                path: <crate::rpc::op::$progress_variant as crate::rpc::Rpc>::PATH,
                command: stringify!($progress_method),
                capability: $progress_capability,
                advertisement: CapabilityAdvertisement::$progress_advertisement,
                scope: ManagementScope::$progress_scope,
                resend: Resend::$progress_resend $(($progress_key))?,
                shape: RouteShape::Progress,
            },)+
            $(RouteRow {
                path: crate::rpc::op::$stream_variant::PATH,
                command: stringify!($stream_method),
                capability: $stream_capability,
                advertisement: CapabilityAdvertisement::$stream_advertisement,
                scope: ManagementScope::$stream_scope,
                resend: Resend::$stream_resend $(($stream_key))?,
                shape: RouteShape::ServerStreaming,
            },)+
            $(RouteRow {
                path: crate::rpc::op::$bidi_variant::PATH,
                command: stringify!($bidi_method),
                capability: $bidi_capability,
                advertisement: CapabilityAdvertisement::$bidi_advertisement,
                scope: ManagementScope::$bidi_scope,
                resend: Resend::$bidi_resend $(($bidi_key))?,
                shape: RouteShape::BidiStreaming,
            },)+
        ];

        /// The capabilities that name no route, in catalog order.
        const BEHAVIOUR_CAPABILITIES: &[(&str, CapabilityAdvertisement)] = &[
            $(($extra_capability, CapabilityAdvertisement::$extra_advertisement),)+
        ];
    };
}

crate::rpc_catalog!(define_capabilities);

fn route_at(path: &str) -> Option<&'static RouteRow> {
    ROUTES.iter().find(|route| route.path == path)
}

/// Whether this exact RPC path accepts one buffered request for fan-out.
/// Client-streaming methods (Exec and Build) require one selected Machine, and so does
/// the question about one Machine's peer pull, which waits on that Machine alone.
#[must_use]
pub fn supports_fanout(path: &str) -> bool {
    use super::{Rpc, op};
    path != op::AwaitPeerPullSent::PATH
        && route_at(path).is_some_and(|route| route.shape != RouteShape::BidiStreaming)
}

/// Whether the route at `path` streams progress before its one answer.
#[must_use]
pub fn streams_progress(path: &str) -> bool {
    route_at(path).is_some_and(|route| route.shape == RouteShape::Progress)
}

/// The capability that names the route at `path`, or `None` for an uncatalogued path.
#[must_use]
pub fn capability_of(path: &str) -> Option<&'static str> {
    route_at(path).map(|route| route.capability)
}

/// The least scope that may call the route at `path`, or `None` for an uncatalogued path.
#[must_use]
pub fn scope_of(path: &str) -> Option<ManagementScope> {
    route_at(path).map(|route| route.scope)
}

/// Whether the call at `path` may end the Management connection that makes it: it changes a
/// slot, a Device or a trusted key, and the one it changes may be the caller's own. Such a
/// connection answers it rather than drain mid-reply.
#[must_use]
pub fn revokes_caller(path: &str) -> bool {
    use super::{Rpc, op};
    matches!(
        path,
        op::SetManagementClient::PATH | op::SetDevice::PATH | op::KeyStep::PATH
    )
}

/// Whether `command` names a request a Machine decodes. A bidi stream is opened on its
/// route and carries no request envelope.
pub(super) fn is_request_command(command: &str) -> bool {
    ROUTES
        .iter()
        .any(|route| route.shape != RouteShape::BidiStreaming && route.command == command)
}

fn catalogued_capabilities() -> impl Iterator<Item = (&'static str, CapabilityAdvertisement)> {
    ROUTES
        .iter()
        .map(|route| (route.capability, route.advertisement))
        .chain(BEHAVIOUR_CAPABILITIES.iter().copied())
}

impl CapabilityAdvertisement {
    /// Capability names this class advertises, in catalog order.
    pub fn capabilities(self) -> impl Iterator<Item = CapabilityName> {
        catalogued_capabilities()
            .filter(move |(_, class)| *class == self)
            .map(|(name, _)| CapabilityName::parse(name).expect("static capability name is valid"))
    }
}

/// Every capability name this binary can serve, whether or not a unit is on now.
#[must_use]
pub fn served_capabilities() -> BTreeSet<String> {
    catalogued_capabilities()
        .map(|(name, _)| name.to_owned())
        .collect()
}
