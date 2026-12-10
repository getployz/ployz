//! Domain and wire contracts shared byte-for-byte by the Ployz CLI and daemon.

#![expect(
    clippy::large_enum_variant,
    reason = "wire and request enums keep the whole payload unboxed so serde, ts-rs and `Rpc::Request` see it; one request or reply holds one"
)]

pub mod authority;
pub mod backup;
pub mod baton;
pub mod canonical;
pub mod cloud_contract;
pub mod config;
mod container_metadata;
mod data_loss;
pub mod decode;
pub mod deploy_progress;
pub mod deploy_steps;
mod dockerfile;
pub mod domain;
mod doors;
pub mod first_key;
mod founding;
pub mod framing;
pub mod hex;
mod hint;
mod host_config;
pub mod host_preparation;
pub mod hpke_suite;
mod image_name;
pub mod labels;
mod log_level;
mod machine;
mod machine_layout;
mod machine_telemetry;
pub mod memory_size;
pub mod metrics;
pub mod namespace;
#[cfg(not(target_arch = "wasm32"))]
pub mod port_holder;
mod ports;
#[cfg(unix)]
pub mod private_fs;
pub mod probe_document;
pub mod recovery_copy;
mod release;
#[cfg(not(target_arch = "wasm32"))]
mod release_mirror;
#[cfg(not(target_arch = "wasm32"))]
pub mod routing;
pub mod rpc;
mod rpc_catalog;
mod rpc_error;
mod runtime_rows;
pub mod scrub;
mod sealed;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod sealed_pins_tests;
mod sealed_record;
mod sealing;
#[cfg(not(target_arch = "wasm32"))]
pub mod sealing_backup;
mod selector;
pub mod separation;
pub mod service;
pub mod shell;
pub mod startup_refusal;
mod storage_capacity;
pub mod stream;
pub mod userinfo;
pub mod value;
mod volume_copy;
mod volume_size;
mod volume_switch;
mod volume_trash;

pub use container_metadata::*;
pub use data_loss::*;
pub use dockerfile::DockerfileFacts;
pub use domain::*;
pub use doors::*;
pub use founding::*;
pub use framing::*;
pub use hex::is_lower_hex;
pub use hint::*;
pub use host_config::*;
pub use image_name::*;
pub use labels::{ContainerKind, CreationKey, Gen};
pub use log_level::*;
pub use machine::*;
pub use machine_layout::*;
pub use machine_telemetry::*;
pub use namespace::*;
pub use ports::*;
pub use release::*;
#[cfg(not(target_arch = "wasm32"))]
pub use release_mirror::*;
#[cfg(not(target_arch = "wasm32"))]
pub use routing::*;
pub use rpc::*;
pub use rpc_error::*;
pub use runtime_rows::*;
pub use sealed::*;
pub use sealed_record::*;
pub use sealing::*;
pub use selector::*;
pub use service::*;
pub use startup_refusal::{STARTUP_REFUSAL_FILE, STARTUP_REFUSED};
pub use storage_capacity::*;
pub use stream::*;
pub use value::*;
pub use volume_copy::*;
pub use volume_size::*;
pub use volume_switch::*;
pub use volume_trash::*;

/// How long a Machine may take to become ready after start or restart,
/// including a first Corrosion image pull. systemd start is extended up to
/// this long; clients waiting for Participating must wait at least this long.
pub const MACHINE_START_WAIT: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// What a Machine that enforces Device approval says when an Operator asks it to `Build`
/// or `MintBuildGrant`. Clients compare against it to show the refusal as it is.
pub const BUILD_REFUSED_BY_ENFORCEMENT: &str =
    "This server runs only builds an approved device starts.";

/// Daemon exit status for an operator-actionable Docker network or WireGuard
/// interface refusal.
pub const NETWORK_CONFLICT_EXIT_STATUS: u8 = 78;

/// How long a route change waits for every live proxy's ack: the Deploy executor's
/// wait, and the daemon's boot pass under one deadline.
pub const ACK_WAIT: std::time::Duration = std::time::Duration::from_secs(300);

/// Safe operator recovery shared by daemon diagnostics and lifecycle commands.
pub const DOCKER_NETWORK_CONFLICT_RECOVERY: &str = "run `systemctl stop ployz.socket ployz`; run `docker network inspect ployz` and identify the network owner from its labels and attached containers; safely remove or migrate every attached container through its owning deployment; after confirming the network is empty and no longer needed, run `docker network rm ployz`; run `systemctl reset-failed ployz.socket ployz`; run `systemctl start ployz`";
