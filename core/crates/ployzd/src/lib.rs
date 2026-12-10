//! Linux daemon runtime for one Ployz Machine.

pub(crate) mod backup_catalog;
pub(crate) mod backup_restore;
pub(crate) mod backup_upload;
pub(crate) mod boot_pass;
pub(crate) mod bucket;
mod build;

pub use ployzd_volplugin::VOLUME_PLUGIN_SOCKET;
pub(crate) use ployzd_volplugin::{
    VolumePluginStatus, dataset_layout, faults, filesystem, machine_pool, mutation,
    socket_activation, volume_copy, volume_send,
};

mod docker_image;

pub(crate) mod backoff;
pub(crate) mod certificates;
pub mod corrosion;
pub mod daemon;
pub mod diag;
pub mod dns;
pub mod docker;
pub mod github;
mod host_capacity;
pub mod host_facts;
pub(crate) mod images;
pub(crate) mod ingress;
pub mod installer;
pub(crate) mod live_routes;
pub mod logs;
pub mod machine;
pub mod machine_api;
pub(crate) mod machine_api_socket;
pub(crate) mod machine_files;
pub mod management;
pub(crate) mod mesh_peer;
pub mod network;
pub mod observe;
pub(crate) mod progress;
pub(crate) mod reach;
pub(crate) mod route_acks;
pub(crate) mod runtime_changes;
pub(crate) mod runtime_probe;
pub mod runtime_unit;
pub mod sealed_env;
pub mod sealing_key;
mod storage;
pub(crate) mod systemd_timeout;
#[cfg(test)]
#[path = "../tests/test_dir/mod.rs"]
mod test_dir;
pub mod trace;
pub(crate) mod units;
pub(crate) mod written;
