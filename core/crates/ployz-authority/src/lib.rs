//! What a Machine checks before it acts on a person's signature.

#![expect(
    clippy::large_enum_variant,
    reason = "wire and request enums keep the whole payload unboxed so serde, ts-rs and `Rpc::Request` see it; one request or reply holds one"
)]

pub mod authority;

use ployz_model::*;
