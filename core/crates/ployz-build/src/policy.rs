//! Execution-host resource ceilings and administration of retained builder cache.

use crate::{Admission, BuildError, Docker, HostPolicy, Streams, builder::Builder};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::Path};

/// Without a configured GC target, keep this share of the Docker root free.
const DEFAULT_MIN_FREE_PERCENT: u64 = 20;

/// Cache cap when none is configured. BuildKit evicts one record whenever a
/// free-space target alone is already met (its keep target equals the cache
/// size, which is not "under" it); any cap above the cache size avoids that.
/// 2^62 bytes survives Buildx's float byte parsing exactly.
const UNCAPPED_CACHE_BYTES: u64 = 1 << 62;

/// Parsed only from the execution host, never from captured source or requests.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Resources {
    cpu_cores: Option<f64>,
    memory_bytes: Option<u64>,
    cache_bytes: Option<u64>,
    min_free_bytes: Option<u64>,
    #[serde(skip)]
    pub(crate) eviction: CacheEviction,
}

/// Who evicts a worker's cache. A Machine's Builds prune after their batch, Images
/// first, so the worker's own GC must not evict ahead of them; a developer's Docker
/// root may be unreadable, so their workers keep collecting on their own.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum CacheEviction {
    #[default]
    Worker,
    OrderedPrune,
}

impl Resources {
    pub(crate) fn load(path: &Path) -> Result<Self, BuildError> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(BuildError::Prerequisite(format!(
                    "read {}: {error}",
                    path.display()
                )));
            }
        };
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Self, BuildError> {
        let policy: Self = serde_norway::from_slice(bytes).map_err(|error| {
            BuildError::Prerequisite(format!("invalid host build.yaml: {error}"))
        })?;
        if policy
            .cpu_cores
            .is_some_and(|cores| !cores.is_finite() || !(0.01..=1_000_000.0).contains(&cores))
        {
            return Err(BuildError::Prerequisite(
                "build cpu_cores must be finite and between 0.01 and 1000000".into(),
            ));
        }
        if policy
            .memory_bytes
            .is_some_and(|bytes| !(6 * 1024 * 1024..=i64::MAX as u64).contains(&bytes))
        {
            return Err(BuildError::Prerequisite(
                "build memory_bytes must be at least 6291456 and fit a signed 64-bit byte count"
                    .into(),
            ));
        }
        for bytes in [policy.cache_bytes, policy.min_free_bytes]
            .into_iter()
            .flatten()
        {
            if bytes == 0 || bytes > i64::MAX as u64 {
                return Err(BuildError::Prerequisite(
                    "build GC targets must be positive signed 64-bit byte counts".into(),
                ));
            }
        }
        Ok(policy)
    }

    pub(crate) fn check_support(&self, info: &serde_json::Value) -> Result<(), BuildError> {
        for (required, capabilities) in [
            (self.cpu_cores.is_some(), ["CpuCfsPeriod", "CpuCfsQuota"]),
            (self.memory_bytes.is_some(), ["MemoryLimit", "SwapLimit"]),
        ] {
            if required
                && capabilities
                    .iter()
                    .any(|name| info.get(name).and_then(serde_json::Value::as_bool) != Some(true))
            {
                return Err(BuildError::Prerequisite(format!(
                    "Docker did not report support for configured build limits: {}",
                    capabilities.join(", ")
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn worker_arguments(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        if let Some(cores) = self.cpu_cores {
            arguments.extend([
                "--driver-opt".into(),
                "cpu-period=100000".into(),
                "--driver-opt".into(),
                format!("cpu-quota={:.0}", cores * 100_000.0),
            ]);
        }
        if let Some(bytes) = self.memory_bytes {
            arguments.extend([
                "--driver-opt".into(),
                format!("memory={bytes}"),
                "--driver-opt".into(),
                format!("memory-swap={bytes}"),
            ]);
        }
        arguments
    }

    pub(crate) fn preparation_arguments(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        if let Some(cores) = self.cpu_cores {
            arguments.extend([
                "--cpu-period".into(),
                "100000".into(),
                "--cpu-quota".into(),
                format!("{:.0}", cores * 100_000.0),
            ]);
        }
        if let Some(bytes) = self.memory_bytes {
            arguments.extend([
                "--memory".into(),
                bytes.to_string(),
                "--memory-swap".into(),
                bytes.to_string(),
            ]);
        }
        arguments
    }

    pub(crate) const fn cache_floor(&self) -> CacheFloor {
        match (self.cache_bytes, self.min_free_bytes) {
            (None, None) => CacheFloor::FifthOfRoot,
            (_, Some(bytes)) => CacheFloor::Bytes(bytes),
            (Some(_), None) => CacheFloor::CacheSizeOnly,
        }
    }

    pub(crate) fn collect_cache(
        &self,
        docker: &Docker<'_>,
        builder: &str,
    ) -> Result<Option<FreedCache>, BuildError> {
        let min_free_bytes = match self.cache_floor() {
            CacheFloor::Bytes(bytes) => Some(bytes),
            CacheFloor::CacheSizeOnly => None,
            // An unreadable Docker root (remote endpoint, non-root user) skips this
            // prune; a developer's worker still applies its percentage on its own GC.
            CacheFloor::FifthOfRoot => match docker_root_total_bytes(docker) {
                Some(total) => CacheFloor::FifthOfRoot.bytes(total),
                None => return Ok(None),
            },
        };
        let arguments = self.prune_arguments(builder, min_free_bytes);
        docker
            .run(
                "collect retained Ployz build cache",
                &arguments.iter().map(String::as_str).collect::<Vec<_>>(),
                Streams::Captured,
            )
            .map(|printed| reclaimed(&printed))
    }

    /// Always capped: with only a free-space target that is already met,
    /// BuildKit still evicts one record (see `UNCAPPED_CACHE_BYTES`).
    fn prune_arguments(&self, builder: &str, min_free_bytes: Option<u64>) -> Vec<String> {
        let mut arguments = vec![
            "buildx".into(),
            "prune".into(),
            "--builder".into(),
            builder.into(),
            "--all".into(),
            "--force".into(),
            "--reserved-space".into(),
            "0".into(),
            "--max-used-space".into(),
            self.max_used_bytes().to_string(),
        ];
        if let Some(bytes) = min_free_bytes {
            arguments.extend(["--min-free-space".into(), bytes.to_string()]);
        }
        arguments
    }

    /// Each build slot keeps a Full and a Free cache, so each takes half of `cache_bytes`,
    /// at least a byte: BuildKit reads 0 as no limit.
    fn max_used_bytes(&self) -> u64 {
        self.cache_bytes
            .map_or(UNCAPPED_CACHE_BYTES, |bytes| (bytes / 2).max(1))
    }

    /// Every BuildKit runs on the host network and owns its bridge, so two
    /// that shared one would hand out the same addresses and delete the
    /// bridge under each other.
    pub(crate) fn buildkit_config(&self, bridge: u8) -> String {
        // BuildKit's default reservedSpace can exceed a small host budget.
        // Give its GC permission to reclaim down to zero.
        let mut config = format!(
            "[worker.oci]\nnetworkMode = \"bridge\"\nbridgeName = \"{}\"\nbridgeSubnet = \"10.10.{bridge}.0/24\"\ngc = {}\nreservedSpace = 0\n",
            crate::builder::bridge_name(bridge),
            self.eviction == CacheEviction::Worker,
        );
        if self.cache_bytes.is_none() && self.min_free_bytes.is_none() {
            config.push_str(&format!("minFreeSpace = \"{DEFAULT_MIN_FREE_PERCENT}%\"\n"));
        }
        config.push_str(&format!("maxUsedSpace = {}\n", self.max_used_bytes()));
        if let Some(bytes) = self.min_free_bytes {
            config.push_str(&format!("minFreeSpace = {bytes}\n"));
        }
        config
    }
}

/// The total `buildx prune` printed, `Total reclaimed space: 1.2GB` or an older Buildx's
/// `Total:\t1.2GB`, as `1.2 GB`; `None` for a zero or missing total.
fn reclaimed(printed: &str) -> Option<FreedCache> {
    let total = printed
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("Total")?.split_once(':'))?
        .1
        .trim();
    let unit = total.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = total.split_at(unit);
    (number.parse::<f64>().ok()? > 0.0).then(|| FreedCache(format!("{number} {unit}")))
}

/// The free space a Build keeps on its Docker root before it frees cache.
#[derive(Clone, Copy, Debug)]
pub enum CacheFloor {
    Bytes(u64),
    FifthOfRoot,
    /// Only `cache_bytes` is set: Builds keep no free space.
    CacheSizeOnly,
}

impl CacheFloor {
    /// The floor on a Docker root of `docker_root_total_bytes`.
    #[must_use]
    pub const fn bytes(self, docker_root_total_bytes: u64) -> Option<u64> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            Self::FifthOfRoot => Some(docker_root_total_bytes / 100 * DEFAULT_MIN_FREE_PERCENT),
            Self::CacheSizeOnly => None,
        }
    }
}

pub(crate) struct FreedCache(String);

impl std::fmt::Display for FreedCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn docker_root_total_bytes(docker: &Docker<'_>) -> Option<u64> {
    docker_root_stat(docker).map(|stat| stat.f_blocks.saturating_mul(stat.f_frsize))
}

/// Whether the Docker root reads at least [`ployz_core::DOCKER_ROOT_NEARLY_FULL_BYTES`]
/// free, so a Build may leave its cache to a later one. An unreadable root has no room.
pub(crate) fn room_to_defer(docker: &Docker<'_>) -> bool {
    docker_root_stat(docker).is_some_and(|stat| {
        stat.f_bavail.saturating_mul(stat.f_frsize) >= ployz_core::DOCKER_ROOT_NEARLY_FULL_BYTES
    })
}

fn docker_root_stat(docker: &Docker<'_>) -> Option<rustix::fs::StatVfs> {
    let root = docker
        .run(
            "inspect the Docker root",
            &["info", "--format", "{{.DockerRootDir}}"],
            Streams::Captured,
        )
        .ok()?;
    rustix::fs::statvfs(root.trim()).ok()
}

/// Clear only this host user's Ployz-owned BuildKit cache. Run on the execution
/// host as the same user as its Builds; no daemon is needed for local use.
/// Completed Docker images and unrelated Docker data are preserved.
///
/// # Errors
/// Refuses a running Build or a quarantined slot whose processes still run,
/// invalid host configuration, a builder whose worker name a container Ployz
/// did not create holds (after clearing the rest), and
/// reports upstream launch/prune errors or unconfirmed cleanup.
pub fn clear_cache(policy: &HostPolicy) -> Result<(), BuildError> {
    // Every build slot keeps a cache for each access; stop at the first refusal.
    let environment: BTreeMap<String, String> = std::env::vars().collect();
    let (slots, listed) = crate::builder::Lock::slots(policy, &environment, true);
    let mut foreign = Vec::new();
    for slot in slots {
        for access in [crate::Access::Full, crate::Access::Free] {
            foreign.extend(clear_slot_cache(policy, slot, access)?);
        }
    }
    // Slots only Docker knows were missed if it could not list them.
    listed?;
    if foreign.is_empty() {
        Ok(())
    } else {
        Err(crate::builder::foreign_all(&foreign))
    }
}

/// Clear one builder's cache, and name the containers Ployz did not create
/// that hold its names. One holding its worker's name leaves the cache.
fn clear_slot_cache(
    policy: &HostPolicy,
    slot: usize,
    access: crate::Access,
) -> Result<Vec<String>, BuildError> {
    let admission = Admission::try_acquire_slot(policy, slot)?.with_access(access);
    let environment: BTreeMap<String, String> = std::env::vars().collect();
    // Private command output must not collide with a concurrent caller or a Build.
    let directory = policy
        .state_directory
        .join(format!("cache-clear-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&directory)
        .map_err(|error| BuildError::Prerequisite(format!("stage cache clearing: {error}")))?;
    let recorder = admission.lock.recorder();
    let docker = Docker {
        program: &policy.docker,
        environment: &environment,
        working_dir: &directory,
        deadline: admission.deadline,
        cancellation: Some(&admission.cancellation),
        progress: None,
        recorder: Some(&recorder),
    };
    let result = (|| {
        docker.require_local()?;
        let mut foreign = Vec::new();
        for name in crate::builder::slot_names(access, slot) {
            if crate::builder::holder(&docker, &name)? == crate::builder::Holder::Other {
                foreign.push(name);
            }
        }
        // The worker's name comes first: its holder would be started in.
        if foreign.first() == Some(&crate::builder::container(&access.builder(slot))) {
            return Ok(foreign);
        }
        // A Free Build's builder is made only by a Free Build: a host that never ran one
        // has no cache to clear.
        if access == crate::Access::Free && !holds_cache(&docker, &access.builder(slot))? {
            return Ok(foreign);
        }
        let builder = Builder::acquire(
            &docker,
            admission.lock,
            admission.access,
            &admission.resources,
            None,
            crate::builder::Reuse::Never,
        )?;
        let result = docker
            .run(
                "start the builder for cache clearing",
                &["buildx", "inspect", builder.name(), "--bootstrap"],
                Streams::Captured,
            )
            .and_then(|_| {
                docker
                    .run(
                        "clear Ployz build cache",
                        &[
                            "buildx",
                            "prune",
                            "--builder",
                            builder.name(),
                            "--all",
                            "--force",
                        ],
                        Streams::Captured,
                    )
                    .map(|_| ())
            });
        builder.finish(result).map(|()| foreign)
    })();
    if !result.as_ref().is_err_and(BuildError::is_unknown) {
        let _ = fs::remove_dir_all(directory);
    }
    result
}

/// Whether `builder` left a cache volume on this host.
fn holds_cache(docker: &Docker<'_>, builder: &str) -> Result<bool, BuildError> {
    let volume = format!("buildx_buildkit_{builder}0_state");
    let listed = docker.run(
        "look for the build cache",
        &[
            "volume",
            "ls",
            "--quiet",
            "--filter",
            &format!("name={volume}"),
        ],
        Streams::Captured,
    )?;
    Ok(listed.lines().any(|line| line.trim() == volume))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prune_says_what_it_freed_only_when_it_freed_something() {
        let rows = "ID\tRECLAIMABLE\tSIZE\tLAST ACCESSED\nabc\ttrue\t1.2GB\t2 days ago\n";
        assert_eq!(
            reclaimed(&format!("{rows}Total reclaimed space: 1.234GB\n"))
                .map(|freed| freed.to_string())
                .as_deref(),
            Some("1.234 GB")
        );
        assert_eq!(
            reclaimed(&format!("{rows}Total:\t512MB\n"))
                .map(|freed| freed.to_string())
                .as_deref(),
            Some("512 MB")
        );
        assert!(reclaimed("Total reclaimed space: 0B\n").is_none());
        assert!(reclaimed("").is_none());
    }

    #[test]
    fn host_configuration_rejects_invalid_limits_and_defaults_gc_to_a_fifth_free() {
        let defaults = Resources::parse(b"{}").unwrap();
        assert!(defaults.worker_arguments().is_empty());
        assert!(defaults.preparation_arguments().is_empty());
        assert_eq!(
            defaults.buildkit_config(0),
            "[worker.oci]\nnetworkMode = \"bridge\"\nbridgeName = \"ployz-build0\"\nbridgeSubnet = \"10.10.0.0/24\"\ngc = true\nreservedSpace = 0\nminFreeSpace = \"20%\"\nmaxUsedSpace = 4611686018427387904\n"
        );
        assert_eq!(
            Resources::parse(b"cache_bytes: 1073741824")
                .unwrap()
                .buildkit_config(3),
            "[worker.oci]\nnetworkMode = \"bridge\"\nbridgeName = \"ployz-build3\"\nbridgeSubnet = \"10.10.3.0/24\"\ngc = true\nreservedSpace = 0\nmaxUsedSpace = 536870912\n"
        );
        let machine = Resources {
            eviction: CacheEviction::OrderedPrune,
            ..Resources::default()
        };
        assert!(machine.buildkit_config(0).contains("\ngc = false\n"));
        for invalid in [
            "cpu_cores: 0",
            "cpu_cores: .nan",
            "cpu_cores: .inf",
            "cpu_cores: -1",
            "memory_bytes: 0",
            "memory_bytes: -1",
            "cache_bytes: 0",
            "min_free_bytes: 18446744073709551615",
            "concurrency: 2",
        ] {
            assert!(Resources::parse(invalid.as_bytes()).is_err(), "{invalid}");
        }
        assert!(Resources::parse(b"cpu_cores: 0.5\nmemory_bytes: 536870912\ncache_bytes: 1073741824\nmin_free_bytes: 2147483648").is_ok());
    }

    #[test]
    fn cache_collection_always_caps_used_space_so_a_met_free_target_evicts_nothing() {
        let max_used = |yaml: &[u8]| {
            let arguments = Resources::parse(yaml)
                .unwrap()
                .prune_arguments("ployz-0", Some(1));
            arguments
                .iter()
                .skip_while(|argument| *argument != "--max-used-space")
                .nth(1)
                .expect("prune always passes --max-used-space")
                .clone()
        };
        assert_eq!(max_used(b"{}"), "4611686018427387904");
        assert_eq!(max_used(b"min_free_bytes: 1"), "4611686018427387904");
        // A slot's Full and Free caches together stay within it.
        assert_eq!(max_used(b"cache_bytes: 1073741824"), "536870912");
        assert_eq!(max_used(b"cache_bytes: 1"), "1");
    }
}
