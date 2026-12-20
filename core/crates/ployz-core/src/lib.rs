//! Domain and wire contracts shared byte-for-byte by the Ployz CLI and daemon.

#![expect(
    clippy::large_enum_variant,
    reason = "wire and request enums keep the whole payload unboxed so serde, ts-rs and `Rpc::Request` see it; one request or reply holds one"
)]

pub mod cloud_contract;
mod data_loss;
pub mod decode;
pub mod deploy_progress;
mod dockerfile;
mod doors;
pub mod first_key;
pub mod framing;
pub mod host_preparation;
mod machine;
mod machine_layout;
pub mod memory_size;
pub mod metrics;
pub mod namespace;
pub mod patch;
#[cfg(not(target_arch = "wasm32"))]
pub mod port_holder;
mod ports;
pub mod printable;
#[cfg(unix)]
pub mod private_fs;
pub mod probe_document;
pub mod recovery_copy;
mod release;
#[cfg(all(unix, not(target_arch = "wasm32")))]
mod release_download;
#[cfg(not(target_arch = "wasm32"))]
mod release_mirror;
#[cfg(not(target_arch = "wasm32"))]
pub mod routing;
pub mod rpc;
mod runtime_rows;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod sealed_pins_tests;
#[cfg(not(target_arch = "wasm32"))]
pub mod sealing_backup;
pub mod service;
pub mod shell;
pub mod startup_refusal;
pub mod stream;
mod volume_copy;
mod volume_size;
mod volume_trash;

/// The largest encoded Machine RPC message a daemon sends and a client accepts.
pub const MACHINE_RPC_MESSAGE_SIZE_LIMIT: usize = 64 * 1024 * 1024;

pub use data_loss::*;
pub use dockerfile::DockerfileFacts;
pub use doors::*;
pub use framing::*;
pub use machine::*;
pub use machine_layout::*;
pub use namespace::*;
pub use ployz_authority::authority;
pub use ployz_model::*;
pub use ports::*;
pub use release::*;
#[cfg(all(unix, not(target_arch = "wasm32")))]
pub use release_download::*;
#[cfg(not(target_arch = "wasm32"))]
pub use release_mirror::*;
#[cfg(not(target_arch = "wasm32"))]
pub use routing::*;
pub use rpc::*;
pub use runtime_rows::*;
pub use service::*;
pub use startup_refusal::{STARTUP_REFUSAL_FILE, STARTUP_REFUSED};
pub use stream::*;
pub use volume_copy::*;
pub use volume_size::*;
pub use volume_trash::*;

/// How long a Machine may take to become ready after start or restart.
/// Clients waiting for Participating must allow the full systemd start timeout.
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
