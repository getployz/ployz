//! Linux daemon runtime for one Ployz Machine.

pub(crate) mod backup_catalog;
pub(crate) mod backup_restore;
pub(crate) mod backup_upload;
pub(crate) mod boot_pass;
pub(crate) mod bucket;
mod build;

/// Numeric status returned by the Ployz Docker Volume plugin.
#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct VolumePluginStatus {
    /// Current ZFS dataset byte bound.
    pub(crate) bound_bytes: u64,
    /// Current referenced ZFS dataset bytes.
    pub(crate) used_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) incarnation: Option<ployz_core::VolumeIncarnation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) incarnation_error: Option<String>,
}

impl VolumePluginStatus {
    fn observe<E: std::fmt::Display>(
        &mut self,
        incarnation: Result<ployz_core::VolumeIncarnation, E>,
    ) {
        match incarnation {
            Ok(incarnation) => self.incarnation = Some(incarnation),
            Err(error) => self.incarnation_error = Some(error.to_string()),
        }
    }
}

/// Where Docker finds the Ployz Volume plugin, and where the daemon reaches it.
pub const VOLUME_PLUGIN_SOCKET: &str = "/run/docker/plugins/ployz.sock";

mod docker_image;

pub(crate) mod backoff;
pub(crate) mod certificates;
pub mod corrosion;
pub mod daemon;
pub(crate) mod dataset_layout;
pub mod diag;
pub mod dns;
pub mod docker;
pub(crate) mod faults;
pub(crate) mod filesystem;
pub mod github;
mod host_capacity;
pub(crate) mod host_command;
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
pub(crate) mod machine_pool;
pub mod management;
pub(crate) mod mesh_peer;
pub(crate) mod mutation;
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
pub(crate) mod socket_activation;
mod storage;
pub(crate) mod systemd_timeout;
#[cfg(test)]
#[path = "../tests/test_dir/mod.rs"]
mod test_dir;
pub mod trace;
pub(crate) mod units;
pub(crate) mod volume_copy;
pub mod volume_plugin;
pub(crate) mod volume_send;
pub(crate) mod written;
