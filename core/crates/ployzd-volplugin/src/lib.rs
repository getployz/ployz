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

#[cfg(all(test, feature = "verify-faults"))]
pub(crate) mod test_diag {
    use std::{
        io::{self, Write},
        sync::{Arc, Mutex},
    };

    use tracing::subscriber::DefaultGuard;
    use tracing_subscriber::{EnvFilter, fmt::MakeWriter, layer::SubscriberExt as _};

    pub(crate) const ENV: &str = "PLOYZ_LOG";

    #[derive(Clone, Default)]
    pub(crate) struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("capture").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Capture {
        type Writer = Self;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    impl Capture {
        pub(crate) fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("capture")).into_owned()
        }
    }

    fn subscriber<W>(
        writer: W,
    ) -> impl tracing::Subscriber
    + for<'span> tracing_subscriber::registry::LookupSpan<'span>
    + Send
    + Sync
    where
        W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
    {
        let journal = tracing_subscriber::fmt::layer()
            .with_writer(writer)
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .compact();
        tracing_subscriber::registry()
            .with(EnvFilter::new("info"))
            .with(journal)
    }

    pub(crate) fn capture() -> (Capture, DefaultGuard) {
        let capture = Capture::default();
        let guard = tracing::subscriber::set_default(subscriber(capture.clone()));
        (capture, guard)
    }

    pub(crate) fn init_journal() {
        tracing::subscriber::set_global_default(subscriber(io::stderr))
            .expect("tracing subscriber already installed");
    }
}
