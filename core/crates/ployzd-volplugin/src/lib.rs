//! Docker Volume plugin and ZFS storage runtime for one Ployz Machine.

/// Numeric status returned by the Ployz Docker Volume plugin.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub struct VolumePluginStatus {
    /// Current ZFS dataset byte bound.
    pub bound_bytes: u64,
    /// Current referenced ZFS dataset bytes.
    pub used_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incarnation: Option<ployz_core::VolumeIncarnation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incarnation_error: Option<String>,
    /// Where the data began, when this Machine kept the record. Only a listing says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub birth: Option<ployz_core::VolumeBirth>,
}

impl VolumePluginStatus {
    pub fn observe<E: std::fmt::Display>(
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

pub mod dataset_layout;
pub mod faults;
pub mod filesystem;
pub mod host_command;
pub mod machine_pool;
pub mod mutation;
pub mod socket_activation;
pub mod storage;
pub mod volume_copy;
pub mod volume_plugin;
pub mod volume_send;

pub use volume_plugin::{PluginSocket, listener, run};

#[cfg(test)]
mod test_dir {
    use std::{fs, path::PathBuf};

    pub struct TestDir(pub PathBuf);

    impl TestDir {
        pub fn new(prefix: &str) -> Self {
            Self(std::env::temp_dir().join(format!("{prefix}-{}", ployz_core::MachineId::random())))
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
