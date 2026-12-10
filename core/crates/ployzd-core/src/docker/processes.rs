//! A Container's processes as the kernel lists them, so evidence that an exec's command
//! ended rests on nothing Docker reports. Docker starts a Container's process and each exec
//! in it in the Container's cgroup, from outside it: runc starts the process, and
//! containerd's shim takes it as its child once runc exits.

use std::{collections::HashSet, io};

use rustix::fd::OwnedFd;

/// One process, told apart from a later one the kernel gives the same PID.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Process {
    pid: i32,
    start: BootTicks,
}

/// What `/proc/<pid>/stat` says of a running process.
struct Stat {
    process: Process,
    parent: i32,
}

impl Stat {
    /// The process at `pid`, `None` once it exited.
    fn read(pid: i32) -> io::Result<Option<Self>> {
        Ok(Self::read_entry(pid)?.and_then(|(exited, stat)| (!exited).then_some(stat)))
    }

    fn read_entry(pid: i32) -> io::Result<Option<(bool, Self)>> {
        let Some(stat) = read_live(pid, "stat")? else {
            return Ok(None);
        };
        let unreadable = || io::Error::other(format!("unreadable /proc/{pid}/stat"));
        // The command name may hold spaces and parentheses; fields follow its last `)`.
        let fields = stat
            .rsplit_once(')')
            .map(|(_, rest)| rest.split_whitespace().collect::<Vec<_>>())
            .unwrap_or_default();
        let (Some(state), Some(parent), Some(start)) =
            (fields.first(), fields.get(1), fields.get(19))
        else {
            return Err(unreadable());
        };
        Ok(Some((
            matches!(*state, "Z" | "X"),
            Self {
                process: Process {
                    pid,
                    start: BootTicks(start.parse().map_err(|_| unreadable())?),
                },
                parent: parent.parse().map_err(|_| unreadable())?,
            },
        )))
    }
}

/// `/proc/<pid>/<file>`, `None` once that process exited.
fn read_live(pid: i32, file: &str) -> io::Result<Option<String>> {
    match std::fs::read_to_string(format!("/proc/{pid}/{file}")) {
        Ok(read) => Ok(Some(read)),
        // A process exiting mid-read answers ESRCH.
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct BootTicks(u64);

/// CLOCK_BOOTTIME in the clock ticks `/proc/<pid>/stat` counts a process's start in, rounded
/// down as the kernel rounds that start.
pub(super) fn boot_ticks() -> BootTicks {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    let hz = rustix::param::clock_ticks_per_second();
    BootTicks(
        u64::try_from(now.tv_sec).unwrap_or_default() * hz
            + u64::try_from(now.tv_nsec).unwrap_or_default() * hz / 1_000_000_000,
    )
}

/// Whether the process a pidfd holds still runs: the pidfd reads readable once it exited.
fn runs(process: &OwnedFd) -> io::Result<bool> {
    let mut fds = [rustix::event::PollFd::new(
        process,
        rustix::event::PollFlags::IN,
    )];
    let now = rustix::event::Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    Ok(rustix::event::poll(&mut fds, Some(&now))? == 0)
}

pub(super) enum AtPid {
    Exec,
    OutsideCgroup,
    ExecGone,
}

struct Held {
    start: BootTicks,
    inside: bool,
    from_outside: bool,
}

/// A Container's cgroup, read before an exec in it starts, with the processes started into it
/// from outside by then: the Container's process and the execs already running.
pub(super) struct Cgroup {
    /// `/proc/<pid>/cgroup` of the Container's process.
    path: String,
    /// The PID of the Container process's parent, containerd's shim.
    shim: i32,
    before: HashSet<Process>,
}

impl Cgroup {
    /// The cgroup of the Container whose process runs at `init`.
    ///
    /// # Errors
    /// `/proc` can't be read, or the Container's process exited.
    pub(super) fn read(init: u32) -> io::Result<Self> {
        let init = i32::try_from(init).map_err(io::Error::other)?;
        let exited = || io::Error::other("the Container's process exited");
        let path = read_live(init, "cgroup")?.ok_or_else(exited)?;
        let shim = Stat::read(init)?.ok_or_else(exited)?.parent;
        let mut cgroup = Self {
            path,
            shim,
            before: HashSet::new(),
        };
        cgroup.before = cgroup.started_from_outside()?;
        Ok(cgroup)
    }

    /// Whether the process at `pid` runs in this cgroup, `None` once it exited.
    ///
    /// # Errors
    /// Its `/proc` entry can't be read.
    pub(super) fn holds(&self, pid: i32) -> io::Result<Option<bool>> {
        Ok(read_live(pid, "cgroup")?.map(|read| read == self.path))
    }

    pub(super) fn exec_at(
        &self,
        pid: i32,
        process: &OwnedFd,
        first_seen: BootTicks,
    ) -> io::Result<AtPid> {
        let Some(held) = self.read_held(pid, process)? else {
            return Ok(AtPid::ExecGone);
        };
        Ok(
            if held.start > first_seen || (held.inside && !held.from_outside) {
                AtPid::ExecGone
            } else if held.inside {
                AtPid::Exec
            } else {
                AtPid::OutsideCgroup
            },
        )
    }

    fn read_held(&self, pid: i32, process: &OwnedFd) -> io::Result<Option<Held>> {
        loop {
            let Some((_, stat)) = Stat::read_entry(pid)? else {
                return Ok(None);
            };
            let Some(inside) = self.holds(pid)? else {
                return Ok(None);
            };
            let from_outside = stat.parent == self.shim || self.holds(stat.parent)? != Some(true);
            let Some((_, again)) = Stat::read_entry(pid)? else {
                return Ok(None);
            };
            if !runs(process)? {
                return Ok(None);
            }
            if again.parent == stat.parent {
                return Ok(Some(Held {
                    start: stat.process.start,
                    inside,
                    from_outside,
                }));
            }
        }
    }

    /// Whether a process in the cgroup may be an exec Docker started since [`Self::read`]: one
    /// started into it from outside that wasn't there then.
    ///
    /// # Errors
    /// `/proc` can't be read.
    pub(super) fn may_hold_new_exec(&self) -> io::Result<bool> {
        Ok(!self.started_from_outside()?.is_subset(&self.before))
    }

    /// Each process in the cgroup whose parent is the shim or runs outside the cgroup, as an
    /// exec's is while runc starts it, once the shim took it, and once the shim is gone.
    fn started_from_outside(&self) -> io::Result<HashSet<Process>> {
        let members = self.members()?;
        let inside: HashSet<i32> = members.iter().map(|stat| stat.process.pid).collect();
        Ok(members
            .into_iter()
            .filter(|stat| stat.parent == self.shim || !inside.contains(&stat.parent))
            .map(|stat| stat.process)
            .collect())
    }

    /// Each process running in the cgroup.
    fn members(&self) -> io::Result<Vec<Stat>> {
        let mut members = Vec::new();
        for entry in std::fs::read_dir("/proc")? {
            let Some(pid) = entry?
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<i32>().ok())
            else {
                continue;
            };
            if self.holds(pid)? == Some(true)
                && let Some(stat) = Stat::read(pid)?
            {
                members.push(stat);
            }
        }
        Ok(members)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::disallowed_methods, reason = "tests spawn their own fixtures")]

    use super::*;

    #[test]
    fn a_child_of_the_containers_process_is_no_exec() {
        let mut child = std::process::Command::new("sleep")
            .arg("300")
            .spawn()
            .unwrap();
        let pid = rustix::process::Pid::from_child(&child);
        let process =
            rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).unwrap();
        let cgroup = Cgroup::read(std::process::id()).unwrap();

        let at_pid = cgroup.exec_at(pid.as_raw_nonzero().get(), &process, boot_ticks());
        let _ = child.kill();
        let _ = child.wait();
        assert!(matches!(at_pid, Ok(AtPid::ExecGone)));
    }
}
