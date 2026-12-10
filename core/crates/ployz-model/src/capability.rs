//! Every capability name a Machine advertises, one per RPC catalog row and behaviour.

macro_rules! define_capability_names {
    (
        package $package:literal
        unary { $($unary_variant:ident: ($unary_method:ident, $unary_request:ty, $unary_response:ty, $unary_capability:ident, $unary_capability_name:literal, $unary_advertisement:ident, $unary_scope:ident $(, $($unary_more:tt)*)?),)+ }
        progress_streaming { $($progress_variant:ident: ($progress_method:ident, $progress_request:ty, $progress_response:ty, $progress_capability:ident, $progress_capability_name:literal, $progress_advertisement:ident, $progress_scope:ident $(, $($progress_more:tt)*)?),)+ }
        server_streaming { $($stream_variant:ident: ($stream_method:ident, $stream_request:ty, $stream_capability:ident, $stream_capability_name:literal, $stream_advertisement:ident, $stream_scope:ident $(, $($stream_more:tt)*)?),)+ }
        bidi_streaming { $($bidi_variant:ident: ($bidi_method:ident, $bidi_capability:ident, $bidi_capability_name:literal, $bidi_advertisement:ident, $bidi_scope:ident $(, $($bidi_more:tt)*)?),)+ }
        capabilities { $($(#[$extra_meta:meta])* $extra_capability:ident: ($extra_capability_name:literal, $extra_advertisement:ident),)+ }
    ) => {
        $(pub const $unary_capability: &str = $unary_capability_name;)+
        $(pub const $progress_capability: &str = $progress_capability_name;)+
        $(pub const $stream_capability: &str = $stream_capability_name;)+
        $(pub const $bidi_capability: &str = $bidi_capability_name;)+
        $($(#[$extra_meta])* pub const $extra_capability: &str = $extra_capability_name;)+
    };
}

crate::rpc_catalog!(define_capability_names);
