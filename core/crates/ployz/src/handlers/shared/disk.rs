use std::fmt;

use ployz_core::{DockerDiskFlags, MachineName, MachineObservation};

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

/// A Server whose row says its Docker root is under a line something acts on.
pub(in crate::handlers) enum DiskWarning<'a> {
    Full(&'a MachineName),
    UnderBuildFloor(&'a MachineName),
}

impl fmt::Display for DiskWarning<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full(machine) => write!(f, "Server {machine}'s {FULL}"),
            Self::UnderBuildFloor(machine) => write!(f, "Server {machine}'s builds {LOSE_CACHE}"),
        }
    }
}

const FULL: &str = "disk is nearly full. Pulling an image onto it can fail until you free space.";
const LOSE_CACHE: &str = "may lose their cache: its disk is under the space they keep free.";

impl DiskWarning<'_> {
    /// What is wrong, said of the Server named beside it.
    pub(in crate::handlers) fn reason(&self) -> String {
        match self {
            Self::Full(_) => format!("Its {FULL}"),
            Self::UnderBuildFloor(_) => format!("Builds {LOSE_CACHE}"),
        }
    }
}

/// The one warning `disk` raises, a nearly full disk over builds losing their cache.
pub(in crate::handlers) fn disk_warning(
    machine: &MachineName,
    disk: DockerDiskFlags,
) -> Option<DiskWarning<'_>> {
    if disk.nearly_full {
        Some(DiskWarning::Full(machine))
    } else if disk.under_build_floor {
        Some(DiskWarning::UnderBuildFloor(machine))
    } else {
        None
    }
}

pub(in crate::handlers) fn disk_warnings(machines: &[MachineObservation]) -> Vec<DiskWarning<'_>> {
    machines
        .iter()
        .filter_map(|observed| {
            disk_warning(
                &observed.machine.name,
                observed.machine.runtime.docker_disk()?,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ployz_core::{
        DockerDiskFlags, DockerDiskReading, MachineObservation, MembershipObservation,
    };

    use super::{disk_warning, disk_warnings};

    fn flagged(
        machine: char,
        name: &str,
        nearly_full: bool,
        under_build_floor: bool,
    ) -> ployz_core::Machine {
        let mut machine = crate::global_fixtures::machine(machine, name);
        machine.runtime.docker_disk_flags = Some(DockerDiskFlags {
            nearly_full,
            under_build_floor,
        });
        machine
    }

    fn named(machines: Vec<ployz_core::Machine>) -> Vec<String> {
        let machines = machines
            .into_iter()
            .map(|machine| MachineObservation::new(machine, MembershipObservation::Up))
            .collect::<Vec<_>>();
        disk_warnings(&machines)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn a_server_under_its_build_floor_is_named_once_and_a_full_one_only_as_full() {
        assert_eq!(
            named(vec![
                flagged('a', "machine-1", false, true),
                flagged('b', "machine-2", false, false),
                flagged('c', "machine-3", true, true),
                crate::global_fixtures::machine('d', "machine-4"),
            ]),
            [
                "Server machine-1's builds may lose their cache: its disk is under the space they keep free.",
                "Server machine-3's disk is nearly full. Pulling an image onto it can fail until you free space."
            ]
        );
    }

    #[test]
    fn an_older_daemons_free_space_still_warns() {
        let legacy = |machine: char, name: &str, free_bytes: u64| {
            let mut machine = crate::global_fixtures::machine(machine, name);
            machine.runtime.legacy_docker_disk = Some(DockerDiskReading {
                free_bytes,
                observed_at_unix_seconds: 1_700_000_000,
                build_cache_floor_bytes: Some(8_100_000_000),
            });
            machine
        };
        assert_eq!(
            named(vec![
                legacy('a', "machine-1", 30_000_000),
                legacy('b', "machine-2", 4_100_000_000),
                legacy('c', "machine-3", 9_300_000_000),
            ]),
            [
                "Server machine-1's disk is nearly full. Pulling an image onto it can fail until you free space.",
                "Server machine-2's builds may lose their cache: its disk is under the space they keep free."
            ]
        );
    }

    #[test]
    fn server_show_names_a_nearly_full_server_only_as_full() {
        let machine = crate::global_fixtures::machine('a', "machine-1");
        let shown = |free_bytes| {
            disk_warning(
                &machine.name,
                DockerDiskFlags::read(None, free_bytes, Some(8_100_000_000)),
            )
            .map(|warning| warning.reason())
        };
        assert_eq!(
            shown(699_900_000).as_deref(),
            Some(
                "Its disk is nearly full. Pulling an image onto it can fail until you free space."
            )
        );
        assert_eq!(
            shown(4_100_000_000).as_deref(),
            Some("Builds may lose their cache: its disk is under the space they keep free.")
        );
    }
}
