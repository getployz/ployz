use std::fmt;

use ployz_core::{
    DOCKER_ROOT_NEARLY_FULL_BYTES, MachineName, MachineObservation, MembershipObservation,
};

pub(in crate::handlers) fn size(bytes: u64) -> String {
    #[expect(clippy::cast_precision_loss, reason = "display rounding only")]
    let mut value = bytes as f64;
    let mut units = ["B", "KB", "MB", "GB", "TB"].into_iter();
    let mut unit = units.next().unwrap_or_default();
    while value >= 1000.0
        && let Some(next) = units.next()
    {
        value /= 1000.0;
        unit = next;
    }
    let shown = format!("{value:.1}");
    format!("{} {unit}", shown.strip_suffix(".0").unwrap_or(&shown))
}

/// A Server with little space left under its Docker root.
pub(in crate::handlers) struct FullDisk<'a> {
    pub(in crate::handlers) machine: &'a MachineName,
    pub(in crate::handlers) free_bytes: u64,
    as_of: Option<String>,
}

impl FullDisk<'_> {
    /// What is wrong, said of the Server named beside it.
    pub(in crate::handlers) fn reason(&self) -> String {
        format!("Its {self:#}")
    }
}

impl fmt::Display for FullDisk<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !f.alternate() {
            write!(f, "Server {}'s ", self.machine)?;
        }
        write!(
            f,
            "disk is nearly full: {} free for Docker",
            size(self.free_bytes)
        )?;
        if let Some(ago) = &self.as_of {
            write!(f, " as of {ago}")?;
        }
        write!(
            f,
            ". Pulling an image onto it can fail until you free space."
        )
    }
}

pub(in crate::handlers) struct UnderBuildFloor<'a> {
    pub(in crate::handlers) machine: &'a MachineName,
    pub(in crate::handlers) free_bytes: u64,
    pub(in crate::handlers) floor_bytes: u64,
    as_of: Option<String>,
}

impl UnderBuildFloor<'_> {
    pub(in crate::handlers) fn reason(&self) -> String {
        format!("Builds {}", self.lose_cache())
    }

    pub(in crate::handlers) fn of_server(&self) -> String {
        format!("Server {}'s builds {}", self.machine, self.lose_cache())
    }

    fn lose_cache(&self) -> String {
        format!(
            "may lose their cache: {} free{}, under the {} they keep free.",
            size(self.free_bytes),
            self.as_of
                .as_ref()
                .map_or_else(String::new, |ago| format!(" as of {ago}")),
            size(self.floor_bytes)
        )
    }
}

pub(in crate::handlers) enum DiskWarning<'a> {
    Full(FullDisk<'a>),
    UnderBuildFloor(UnderBuildFloor<'a>),
}

impl fmt::Display for DiskWarning<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full(full) => write!(f, "{full}"),
            Self::UnderBuildFloor(under) => f.write_str(&under.of_server()),
        }
    }
}

impl DiskWarning<'_> {
    pub(in crate::handlers) fn reason(&self) -> String {
        match self {
            Self::Full(full) => full.reason(),
            Self::UnderBuildFloor(under) => under.reason(),
        }
    }
}

pub(in crate::handlers) fn disk_warning(
    machine: &MachineName,
    free_bytes: u64,
    floor: Option<u64>,
    as_of: Option<String>,
) -> Option<DiskWarning<'_>> {
    if free_bytes < DOCKER_ROOT_NEARLY_FULL_BYTES {
        return Some(DiskWarning::Full(FullDisk {
            machine,
            free_bytes,
            as_of,
        }));
    }
    let floor_bytes = floor?;
    (free_bytes < floor_bytes).then_some(DiskWarning::UnderBuildFloor(UnderBuildFloor {
        machine,
        free_bytes,
        floor_bytes,
        as_of,
    }))
}

pub(in crate::handlers) fn disk_warnings(
    machines: &[MachineObservation],
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<DiskWarning<'_>> {
    machines
        .iter()
        .filter_map(|observed| {
            let disk = observed.machine.runtime.docker_disk?;
            let as_of = (observed.membership != MembershipObservation::Up)
                .then(|| {
                    i64::try_from(disk.observed_at_unix_seconds)
                        .ok()
                        .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
                })
                .flatten()
                .map(|at| crate::ui::ago(at, now));
            disk_warning(
                &observed.machine.name,
                disk.free_bytes,
                disk.build_cache_floor_bytes,
                as_of,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ployz_core::{DockerDiskReading, MachineObservation, MembershipObservation};

    use super::{disk_warning, disk_warnings};

    fn reading(machine: char, name: &str, free_bytes: u64) -> ployz_core::Machine {
        building(machine, name, free_bytes, None)
    }

    fn building(
        machine: char,
        name: &str,
        free_bytes: u64,
        build_cache_floor_bytes: Option<u64>,
    ) -> ployz_core::Machine {
        let mut machine = crate::global_fixtures::machine(machine, name);
        machine.runtime.docker_disk = Some(DockerDiskReading {
            free_bytes,
            observed_at_unix_seconds: 1_700_000_000,
            build_cache_floor_bytes,
        });
        machine
    }

    fn now() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_700_007_200, 0).unwrap()
    }

    #[test]
    fn a_server_whose_docker_disk_is_nearly_full_is_named() {
        let machines = [
            reading('a', "machine-1", 30_000_000),
            reading('b', "machine-2", 1_000_000_000),
            crate::global_fixtures::machine('c', "machine-3"),
        ]
        .map(|machine| MachineObservation::new(machine, MembershipObservation::Up));
        let named: Vec<String> = disk_warnings(&machines, now())
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            named,
            [
                "Server machine-1's disk is nearly full: 30 MB free for Docker. \
              Pulling an image onto it can fail until you free space."
            ]
        );
    }

    #[test]
    fn a_server_that_is_down_says_how_old_its_reading_is() {
        let machines = [MachineObservation::new(
            reading('a', "machine-1", 30_000_000),
            MembershipObservation::Down,
        )];
        let named: Vec<String> = disk_warnings(&machines, now())
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            named,
            [
                "Server machine-1's disk is nearly full: 30 MB free for Docker as of 2h ago. \
              Pulling an image onto it can fail until you free space."
            ]
        );
    }

    #[test]
    fn a_server_under_its_build_floor_is_named_once_and_a_full_one_only_as_full() {
        let machines = [
            building('a', "machine-1", 4_100_000_000, Some(8_100_000_000)),
            building('b', "machine-2", 9_300_000_000, Some(8_100_000_000)),
            building('c', "machine-3", 500_000_000, Some(8_100_000_000)),
            building('d', "machine-4", 4_100_000_000, None),
        ]
        .map(|machine| MachineObservation::new(machine, MembershipObservation::Up));
        let named: Vec<String> = disk_warnings(&machines, now())
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            named,
            [
                "Server machine-1's builds may lose their cache: 4.1 GB free, under the 8.1 GB they keep free.",
                "Server machine-3's disk is nearly full: 500 MB free for Docker. \
              Pulling an image onto it can fail until you free space."
            ]
        );
    }

    #[test]
    fn a_down_server_under_its_build_floor_says_how_old_its_reading_is() {
        let machines = [MachineObservation::new(
            building('a', "machine-1", 4_100_000_000, Some(8_100_000_000)),
            MembershipObservation::Down,
        )];
        let named: Vec<String> = disk_warnings(&machines, now())
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            named,
            [
                "Server machine-1's builds may lose their cache: 4.1 GB free as of 2h ago, \
              under the 8.1 GB they keep free."
            ]
        );
    }

    #[test]
    fn server_show_names_a_nearly_full_server_only_as_full() {
        let machine = crate::global_fixtures::machine('a', "machine-1");
        let shown = |free_bytes| {
            disk_warning(&machine.name, free_bytes, Some(8_100_000_000), None)
                .map(|warning| warning.reason())
        };
        assert_eq!(
            shown(699_900_000).as_deref(),
            Some(
                "Its disk is nearly full: 699.9 MB free for Docker. \
                 Pulling an image onto it can fail until you free space."
            )
        );
        assert_eq!(
            shown(4_100_000_000).as_deref(),
            Some("Builds may lose their cache: 4.1 GB free, under the 8.1 GB they keep free.")
        );
    }
}
