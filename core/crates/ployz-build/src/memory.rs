//! Builds die before anything else on the host when memory runs out, and say so.

use crate::{BuildError, Docker, Streams};

/// Raises every worker process to the kernel's first pick when the host runs out of
/// memory, which build steps inherit, then prints the worker's memory events.
const YIELD_MEMORY: &str = "for score in /proc/[0-9]*/oom_score_adj; do echo 1000 2>/dev/null > $score; done; cat /sys/fs/cgroup/memory.events || :";
const READ_EVENTS: &str = "cat /sys/fs/cgroup/memory.events";

/// The kernel's running counts for a worker and every step it ran.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MemoryEvents {
    limit_hits: u64,
    kills: u64,
}

impl MemoryEvents {
    fn parse(text: &str) -> Self {
        let count = |key: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix(' ')?.parse().ok())
                .unwrap_or_default()
        };
        Self {
            limit_hits: count("oom"),
            kills: count("oom_kill"),
        }
    }
}

/// Make the running worker `id` yield to every other process on the host.
pub(crate) fn yield_to_services(docker: &Docker<'_>, id: &str) -> Result<MemoryEvents, BuildError> {
    docker
        .run(
            "make the build yield memory to services",
            &["exec", id, "sh", "-c", YIELD_MEMORY],
            Streams::Captured,
        )
        .map(|events| MemoryEvents::parse(&events))
}

/// `error` as [`BuildError::OutOfMemory`] when the kernel killed a process of worker `id`
/// for memory since `before`; otherwise `error` itself.
pub(crate) fn explain(
    docker: &Docker<'_>,
    id: &str,
    before: MemoryEvents,
    limit: Option<u64>,
    error: BuildError,
) -> BuildError {
    if !blamable(&error) {
        return error;
    }
    let docker = docker.releasing();
    let host_ran_out = match docker.run(
        "read the build's memory events",
        &["exec", id, "sh", "-c", READ_EVENTS],
        Streams::Captured,
    ) {
        Ok(events) => {
            let events = MemoryEvents::parse(&events);
            if events.kills <= before.kills {
                return error;
            }
            events.limit_hits <= before.limit_hits
        }
        // Docker's own flag never clears, so it proves nothing after an earlier kill.
        Err(_) if before.kills == 0 && killed(&docker, id) => false,
        Err(_) => return error,
    };
    BuildError::OutOfMemory {
        limit,
        host_ran_out,
        cause: Box::new(error),
    }
}

/// [`explain`] for a helper container `id`, whose own end is all the evidence there is.
pub(crate) fn explain_helper(
    docker: &Docker<'_>,
    id: &str,
    limit: Option<u64>,
    error: BuildError,
) -> BuildError {
    if blamable(&error) && killed(docker, id) {
        BuildError::OutOfMemory {
            limit,
            host_ran_out: false,
            cause: Box::new(error),
        }
    } else {
        error
    }
}

/// A cancelled or timed out Build ended for that reason, whatever the kernel killed.
const fn blamable(error: &BuildError) -> bool {
    matches!(error, BuildError::Docker { .. } | BuildError::Step { .. })
}

/// Whether Docker saw the kernel kill a process of container `id` for memory.
fn killed(docker: &Docker<'_>, id: &str) -> bool {
    docker
        .releasing()
        .run(
            "inspect a build container's end",
            &["inspect", "--format", "{{.State.OOMKilled}}", id],
            Streams::Captured,
        )
        .is_ok_and(|killed| killed.trim() == "true")
}

pub(crate) fn describe(limit: Option<u64>, host_ran_out: bool, cause: &BuildError) -> String {
    let allowed = limit.map(|bytes| ployz_core::Bytes(bytes).to_string());
    let (what, fix) = match (host_ran_out, allowed) {
        (true, Some(allowed)) => (
            format!(
                "The server ran out of memory and stopped this build to protect what else it runs. Builds may use up to {allowed} here, but less was free"
            ),
            "Run fewer parallel jobs in the build, free memory on the server, or build on a bigger server",
        ),
        (true, None) => (
            "The host ran out of memory and stopped this build".into(),
            "Run fewer parallel jobs in the build, or build on a bigger server",
        ),
        (false, Some(allowed)) => (
            format!("The build ran out of memory. It could use up to {allowed}"),
            "Run fewer parallel jobs in the build, set a higher memory_bytes in ~/.ployz/build.yaml on the server, or build on a bigger server",
        ),
        (false, None) => (
            "The build ran out of memory".into(),
            "Run fewer parallel jobs in the build, or build on a bigger server",
        ),
    };
    format!("{what}. {fix}. What failed: {cause}")
}
