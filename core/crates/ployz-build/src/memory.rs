use crate::{BuildError, Docker, Streams};

/// Raises every worker process to the kernel's first pick when the host runs out of
/// memory, which build steps inherit, then prints the worker's memory events.
const YIELD_MEMORY: &str = "for score in /proc/[0-9]*/oom_score_adj; do echo 1000 2>/dev/null > $score; done; cat /sys/fs/cgroup/memory.events || :";
const READ_EVENTS: &str = "cat /sys/fs/cgroup/memory.events";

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

pub(crate) fn yield_to_services(docker: &Docker<'_>, id: &str) -> Result<MemoryEvents, BuildError> {
    docker
        .run(
            "make the build yield memory to services",
            &["exec", id, "sh", "-c", YIELD_MEMORY],
            Streams::Captured,
        )
        .map(|events| MemoryEvents::parse(&events))
}

pub(crate) fn blame_memory_if_killed_since(
    docker: &Docker<'_>,
    worker: &str,
    events_at_start: MemoryEvents,
    limit: Option<u64>,
    error: BuildError,
) -> BuildError {
    if !is_docker_or_step_failure(&error) {
        return error;
    }
    let docker = docker.releasing();
    let killed_before_this_build = events_at_start.kills > 0;
    let host_ran_out = match docker.run(
        "read the build's memory events",
        &["exec", worker, "sh", "-c", READ_EVENTS],
        Streams::Captured,
    ) {
        Ok(events) => {
            let events = MemoryEvents::parse(&events);
            if events.kills <= events_at_start.kills {
                return error;
            }
            events.limit_hits <= events_at_start.limit_hits
        }
        Err(_) if !killed_before_this_build && docker_saw_oom_kill(&docker, worker) => false,
        Err(_) => return error,
    };
    BuildError::OutOfMemory {
        limit,
        host_ran_out,
        cause: Box::new(error),
    }
}

pub(crate) fn blame_memory_if_container_killed(
    docker: &Docker<'_>,
    container: &str,
    limit: Option<u64>,
    error: BuildError,
) -> BuildError {
    if is_docker_or_step_failure(&error) && docker_saw_oom_kill(docker, container) {
        BuildError::OutOfMemory {
            limit,
            host_ran_out: false,
            cause: Box::new(error),
        }
    } else {
        error
    }
}

const fn is_docker_or_step_failure(error: &BuildError) -> bool {
    matches!(error, BuildError::Docker { .. } | BuildError::Step { .. })
}

fn docker_saw_oom_kill(docker: &Docker<'_>, container: &str) -> bool {
    docker
        .releasing()
        .run(
            "inspect a build container's end",
            &["inspect", "--format", "{{.State.OOMKilled}}", container],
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
