use std::sync::atomic::{AtomicUsize, Ordering};

static HELD: AtomicUsize = AtomicUsize::new(0);

/// This user's builder, held by one test at a time across every test process on the host.
///
/// A slot stays quarantined while any Buildx process on the host names its builder, and
/// every test shares this user's builder name, so another test's fake Build would hold it.
pub struct HostBuilder {
    _file: std::fs::File,
}

/// Wait until no other test holds this user's builder, then hold it until the result drops.
///
/// # Panics
/// When the lock file cannot be opened or locked.
#[must_use]
pub fn hold_host_builder() -> HostBuilder {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(std::env::temp_dir().join(format!("{}-tests.lock", crate::builder_name())))
        .expect("open the host builder lock");
    rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive)
        .expect("lock the host builder");
    HELD.fetch_add(1, Ordering::SeqCst);
    HostBuilder { _file: file }
}

impl Drop for HostBuilder {
    fn drop(&mut self) {
        HELD.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Hold this user's builder until the test process exits once it uses slot 0, unless the test
/// already holds it, so no unit test can forget to.
#[cfg(test)]
pub(crate) fn hold_for(slot: usize) {
    static UNTIL_EXIT: std::sync::OnceLock<HostBuilder> = std::sync::OnceLock::new();
    if slot == 0 && HELD.load(Ordering::SeqCst) == 0 {
        UNTIL_EXIT.get_or_init(hold_host_builder);
    }
}
