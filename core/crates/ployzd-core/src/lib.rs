//! Linux daemon runtime library for one Ployz Machine.

pub mod backup_catalog;
pub mod backup_restore;
pub mod backup_upload;
pub mod boot_pass;
pub mod bucket;
pub mod build;

pub use ployzd_volplugin::VOLUME_PLUGIN_SOCKET;
pub use ployzd_volplugin::{
    VolumePluginStatus, dataset_layout, faults, filesystem, machine_pool, mutation,
    socket_activation, volume_copy, volume_send,
};

pub mod docker_image;

pub mod backoff;
#[cfg(test)]
mod certificates;
pub mod diag;
pub mod dns;
pub mod docker;
pub mod github;
pub mod host_capacity;
pub mod host_facts;
pub mod host_posture;
pub mod images;
pub mod ingress;
pub mod installer;
pub mod live_routes;
pub mod logs;
pub mod machine;
pub mod machine_files;
pub mod management;
pub mod mesh_peer;
pub mod network;
pub mod observe;
pub mod owners;
mod proc_net;
pub mod progress;
pub mod reach;
pub mod route_acks;
pub mod runtime_changes;
pub mod runtime_probe;
pub mod runtime_unit;
pub mod sealed_env;
pub mod sealing_key;
pub mod serving;
pub mod storage;
pub mod systemd_timeout;
#[cfg(any(test, feature = "test-support"))]
#[path = "../../ployzd/tests/test_dir/mod.rs"]
pub mod test_dir;
pub mod trace;
pub mod units;
pub mod written;
