use chrono::{DateTime, Utc};
use ployz_core::{MachineName, MachineObservation, SubsystemHealth};

pub(in crate::handlers) struct StorageStuck<'a> {
    pub(in crate::handlers) machine: &'a MachineName,
    since: DateTime<Utc>,
    command: &'a str,
    in_kernel: bool,
}

impl StorageStuck<'_> {
    pub(in crate::handlers) fn reason(&self, now: DateTime<Utc>) -> String {
        let remedy = if self.in_kernel {
            "Run `zpool status` on it: `zpool clear` on a suspended Pool, or a reboot, frees it."
        } else {
            "Run `zpool status` on it."
        };
        format!(
            "Storage stopped answering {} (`{}`). {remedy}",
            crate::ui::ago(self.since, now),
            self.command,
        )
    }

    pub(in crate::handlers) fn warning(&self, now: DateTime<Utc>) -> String {
        format!("Server {}: {}", self.machine, self.reason(now))
    }
}

pub(in crate::handlers) fn storage_stuck(
    observed: &MachineObservation,
) -> Option<StorageStuck<'_>> {
    let (since, command, in_kernel) =
        match observed.machine.runtime.health.as_ref()?.storage.as_ref()? {
            SubsystemHealth::Wedged {
                since_unix_seconds,
                command,
            } => (since_unix_seconds, command, false),
            SubsystemHealth::StuckInKernel {
                since_unix_seconds,
                command,
            } => (since_unix_seconds, command, true),
            SubsystemHealth::Ok | SubsystemHealth::Unrecognized => return None,
        };
    Some(StorageStuck {
        machine: &observed.machine.name,
        since: DateTime::from_timestamp(i64::try_from(*since).ok()?, 0)?,
        command,
        in_kernel,
    })
}

pub(in crate::handlers) fn storage_stuck_all(
    machines: &[MachineObservation],
) -> Vec<StorageStuck<'_>> {
    machines.iter().filter_map(storage_stuck).collect()
}
