/// This user's builder, held by one test at a time across every test process on the host.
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
    HostBuilder { _file: file }
}

#[cfg(test)]
pub(crate) const HELD_BY_PARENT: &str = "PLOYZ_BUILD_TEST_HOST_BUILDER_HELD";

#[cfg(test)]
pub(crate) fn hold_for(slot: usize) {
    static UNTIL_EXIT: std::sync::OnceLock<HostBuilder> = std::sync::OnceLock::new();
    if slot == 0 && std::env::var_os(HELD_BY_PARENT).is_none() {
        UNTIL_EXIT.get_or_init(hold_host_builder);
    }
}
