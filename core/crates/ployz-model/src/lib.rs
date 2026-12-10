//! The vocabulary every Ployz layer shares: values, the domain model, Service config
//! and sealed values.

#![expect(
    clippy::large_enum_variant,
    reason = "wire and request enums keep the whole payload unboxed so serde, ts-rs and `Rpc::Request` see it; one request or reply holds one"
)]

pub mod backup;
pub mod baton;
pub mod canonical;
pub mod capability;
pub mod config;
pub mod container_metadata;
pub mod deploy_steps;
pub mod domain;
pub mod founding;
pub mod hex;
pub mod hint;
pub mod host_config;
pub mod hpke_suite;
pub mod image_name;
pub mod labels;
pub mod log_level;
pub mod machine_telemetry;
pub mod rpc_catalog;
pub mod rpc_error;
pub mod scrub;
pub mod sealed;
pub mod sealed_record;
pub mod sealing;
pub mod selector;
pub mod separation;
pub mod storage_capacity;
pub mod userinfo;
pub mod value;
pub mod volume_switch;
pub use capability::*;
pub use container_metadata::*;
pub use domain::*;
pub use founding::*;
pub use hex::is_lower_hex;
pub use hint::*;
pub use host_config::*;
pub use image_name::*;
pub use labels::{ContainerKind, CreationKey, Gen};
pub use log_level::*;
pub use machine_telemetry::*;
pub use rpc_error::*;
pub use sealed::*;
pub use sealed_record::*;
pub use sealing::*;
pub use selector::*;
pub use storage_capacity::*;
pub use value::*;
pub use volume_switch::*;
