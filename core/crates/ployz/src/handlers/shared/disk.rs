use std::fmt;

use ployz_core::{MachineName, MachineObservation, MembershipObservation};

/// Bytes in decimal units, as storage limits are written, with at most one decimal. Every
/// table says bytes this way, and so does Cloud; --json keeps the bytes.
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
    /// How long ago the Server read it, when it is not up to publish a newer reading.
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

/// Each listed Server whose row reads its Docker root nearly full. A Server that isn't up
/// keeps the reading it last published, so its warning says how old that is.
pub(in crate::handlers) fn full_disks(
    machines: &[MachineObservation],
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<FullDisk<'_>> {
    machines
        .iter()
        .filter_map(|observed| {
            let disk = observed.machine.runtime.docker_disk?;
            disk.nearly_full().then(|| FullDisk {
                machine: &observed.machine.name,
                free_bytes: disk.free_bytes,
                as_of: (observed.membership != MembershipObservation::Up)
                    .then(|| {
                        i64::try_from(disk.observed_at_unix_seconds)
                            .ok()
                            .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
                    })
                    .flatten()
                    .map(|at| crate::ui::ago(at, now)),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ployz_core::{DockerDiskReading, MachineObservation, MembershipObservation};

    use super::full_disks;

    fn reading(machine: char, name: &str, free_bytes: u64) -> ployz_core::Machine {
        let mut machine = crate::global_fixtures::machine(machine, name);
        machine.runtime.docker_disk = Some(DockerDiskReading {
            free_bytes,
            observed_at_unix_seconds: 1_700_000_000,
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
        let named: Vec<String> = full_disks(&machines, now())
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
        let named: Vec<String> = full_disks(&machines, now())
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
}
