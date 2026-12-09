//! Runs the host programs the volume plugin and the send server drive: `zfs`, `zpool`,
//! `fallocate` and `stat`.
//!
//! A suspended Pool or a stuck import blocks a `zfs` or `zpool` call forever, and its
//! caller may hold the installation lock, so every call carries a [`Deadline`]. Past it the
//! call's whole process group gets SIGKILL and the caller gets [`NotResponding`] at once. A
//! group SIGKILL doesn't empty, blocked in the kernel, stays [`stuck`] until it does, and
//! every later call fails at once rather than queue behind it.

use std::{
    io,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime},
};

use rustix::process::{Pid, Signal};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
};

/// How long a call may run before it is killed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Deadline {
    /// A read of state, such as `zfs list` or `zpool list`.
    Listing,
    /// A change, or a read that scans devices, such as `zpool import`.
    Mutation,
}

impl Deadline {
    pub(crate) fn bound(self) -> Duration {
        match self {
            Self::Listing => Duration::from_secs(60),
            Self::Mutation => Duration::from_secs(300),
        }
    }
}

/// A call that ran past its [`Deadline`], or that found an earlier one still [`stuck`].
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{command} has not answered for {}s", seconds_since(*since))]
pub(crate) struct NotResponding {
    pub(crate) command: String,
    pub(crate) since: SystemTime,
    /// SIGKILL left part of it running, blocked in the kernel.
    pub(crate) in_kernel: bool,
}

fn seconds_since(since: SystemTime) -> u64 {
    SystemTime::now()
        .duration_since(since)
        .map_or(0, |elapsed| elapsed.as_secs())
}

impl From<NotResponding> for ployz_core::StorageCapacityError {
    fn from(call: NotResponding) -> Self {
        Self::StorageNotResponding {
            command: call.command,
            since_unix_seconds: call
                .since
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs()),
            in_kernel: call.in_kernel,
        }
    }
}

#[derive(Clone, Debug)]
struct Stuck {
    group: Pid,
    program: PathBuf,
    call: NotResponding,
}

static STUCK: Mutex<Vec<Stuck>> = Mutex::new(Vec::new());
const REAP_POLL: Duration = Duration::from_secs(1);

/// `program` with `args` within `deadline`, retried while exec reports ETXTBSY.
pub(crate) async fn run(program: &Path, args: &[&str], deadline: Deadline) -> io::Result<Output> {
    launch(program, args, deadline, false).await
}

/// [`run`] under `LC_ALL=C`, for output whose wording is judged, which another locale
/// would translate.
pub(crate) async fn run_c(program: &Path, args: &[&str], deadline: Deadline) -> io::Result<Output> {
    launch(program, args, deadline, true).await
}

/// The [`NotResponding`] a [`run`] failed with, if that is why it failed.
pub(crate) fn not_responding(error: &io::Error) -> Option<&NotResponding> {
    error.get_ref()?.downcast_ref()
}

/// The oldest call killed past its deadline whose processes haven't all exited, which
/// fences every call `program` would make.
pub(crate) fn stuck(program: &Path) -> Option<NotResponding> {
    stuck_calls()
        .iter()
        .find(|stuck| fences(&stuck.program, program))
        .map(|stuck| stuck.call.clone())
}

#[cfg(not(test))]
fn fences(_: &Path, _: &Path) -> bool {
    true
}

/// Parallel tests each run fakes from their own directory and fence only themselves.
#[cfg(test)]
fn fences(stuck: &Path, program: &Path) -> bool {
    stuck.parent() == program.parent()
}

async fn launch(
    program: &Path,
    args: &[&str],
    deadline: Deadline,
    c_locale: bool,
) -> io::Result<Output> {
    if let Some(call) = stuck(program) {
        return Err(io::Error::new(io::ErrorKind::TimedOut, call));
    }
    let since = SystemTime::now();
    let mut child = spawn(program, args, c_locale).await?;
    let group = child.id().and_then(|id| Pid::from_raw(id as i32));
    match tokio::time::timeout(bound(program, deadline), collect(&mut child)).await {
        Ok(output) => output,
        Err(_) => {
            let call = NotResponding {
                command: std::iter::once(program.display().to_string())
                    .chain(args.iter().map(|arg| (*arg).to_owned()))
                    .collect::<Vec<_>>()
                    .join(" "),
                since,
                in_kernel: false,
            };
            if let Some(group) = group {
                abandon(child, group, program, call.clone());
            }
            Err(io::Error::new(io::ErrorKind::TimedOut, call))
        }
    }
}

async fn spawn(program: &Path, args: &[&str], c_locale: bool) -> io::Result<Child> {
    let mut attempt = 0;
    loop {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        if c_locale {
            command.env("LC_ALL", "C");
        }
        match command.spawn() {
            // ETXTBSY means exec never started; only that launch error is safe to retry.
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && attempt < 4 => {
                tokio::time::sleep(Duration::from_millis(10 << attempt)).await;
                attempt += 1;
            }
            child => return child,
        }
    }
}

async fn collect(child: &mut Child) -> io::Result<Output> {
    let mut stdout_pipe = child.stdout.take().expect("stdout is piped");
    let mut stderr_pipe = child.stderr.take().expect("stderr is piped");
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let (status, read_stdout, read_stderr) = tokio::join!(
        child.wait(),
        stdout_pipe.read_to_end(&mut stdout),
        stderr_pipe.read_to_end(&mut stderr),
    );
    read_stdout?;
    read_stderr?;
    Ok(Output {
        status: status?,
        stdout,
        stderr,
    })
}

/// Kills `group` and keeps it [`stuck`] until no process of it is left.
fn abandon(mut child: Child, group: Pid, program: &Path, call: NotResponding) {
    let _ = rustix::process::kill_process_group(group, Signal::KILL);
    stuck_calls().push(Stuck {
        group,
        program: program.to_owned(),
        call,
    });
    tokio::spawn(async move {
        let _ = child.wait().await;
        loop {
            let _ = rustix::process::kill_process_group(group, Signal::KILL);
            if rustix::process::test_kill_process_group(group).is_err() {
                break;
            }
            let in_kernel = in_kernel(group);
            if let Some(stuck) = stuck_calls().iter_mut().find(|stuck| stuck.group == group) {
                stuck.call.in_kernel = in_kernel;
            }
            tokio::time::sleep(REAP_POLL).await;
        }
        stuck_calls().retain(|stuck| stuck.group != group);
    });
}

/// Whether a process of `group` sleeps uninterruptibly, where SIGKILL can't reach it.
fn in_kernel(group: Pid) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        std::fs::read_to_string(entry.path().join("stat"))
            .ok()
            .and_then(|stat| {
                let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
                let state = fields.next()?;
                let process_group = fields.nth(1)?.parse::<i32>().ok()?;
                Some(state == "D" && process_group == group.as_raw_nonzero().get())
            })
            .unwrap_or(false)
    })
}

fn stuck_calls() -> MutexGuard<'static, Vec<Stuck>> {
    STUCK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(not(test))]
fn bound(_: &Path, deadline: Deadline) -> Duration {
    deadline.bound()
}

#[cfg(test)]
fn bound(program: &Path, deadline: Deadline) -> Duration {
    test_bounds::get(program).unwrap_or_else(|| deadline.bound())
}

/// Shorter bounds for fake programs, by path, so parallel tests don't share one.
#[cfg(test)]
pub(crate) mod test_bounds {
    use std::{
        path::{Path, PathBuf},
        sync::Mutex,
        time::Duration,
    };

    static BOUNDS: Mutex<Vec<(PathBuf, Duration)>> = Mutex::new(Vec::new());

    pub(crate) fn set(program: &Path, bound: Duration) {
        BOUNDS.lock().unwrap().push((program.to_owned(), bound));
    }

    pub(super) fn get(program: &Path) -> Option<Duration> {
        BOUNDS
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(held, _)| held == program)
            .map(|(_, bound)| *bound)
    }
}

/// What an exit 0 proves.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Exit {
    /// The exit status alone decides.
    Status,
    /// A ZFS listing an absence is judged from. ZFS exits 0 when it stopped iterating on
    /// an error and says so only on stderr, so any stderr fails it.
    Listing,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Ran {
    Succeeded,
    Failed,
    /// Exit 0 with stderr, under [`Exit::Listing`].
    StoppedEarly,
}

impl Exit {
    pub(crate) fn judge(self, output: &Output) -> Ran {
        if !output.status.success() {
            Ran::Failed
        } else if matches!(self, Self::Listing) && !output.stderr.trim_ascii().is_empty() {
            Ran::StoppedEarly
        } else {
            Ran::Succeeded
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn program(dir: &Path, body: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join("zfs");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn alive(pid: &str) -> bool {
        fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            !stat
                .rsplit_once(')')
                .unwrap()
                .1
                .trim_start()
                .starts_with('Z')
        })
    }

    #[tokio::test]
    async fn a_hung_call_and_its_helpers_are_killed_at_the_deadline() {
        let dir = crate::test_dir::TestDir::new("host-command-hung");
        let pids = dir.0.join("pids");
        let zfs = program(
            &dir.0,
            &format!(
                "sleep 600 & echo $! > {pids}; echo $$ >> {pids}; wait",
                pids = pids.display()
            ),
        );
        test_bounds::set(&zfs, Duration::from_millis(300));

        let started = std::time::Instant::now();
        let error = run(&zfs, &["list", "tank"], Deadline::Listing)
            .await
            .unwrap_err();

        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(
            not_responding(&error).unwrap().command,
            format!("{} list tank", zfs.display())
        );
        let pids = fs::read_to_string(pids).unwrap();
        for _ in 0..100 {
            if !pids.lines().any(alive) {
                break;
            }
            // real-wait: SIGKILLed processes leave /proc on the kernel's clock.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !pids.lines().any(alive),
            "part of the hung call outlived its deadline: {pids}"
        );
    }

    #[tokio::test]
    async fn every_call_fails_at_once_while_a_killed_call_is_stuck_in_the_kernel() {
        let dir = crate::test_dir::TestDir::new("host-command-stuck");
        let zfs = program(&dir.0, "echo listed");
        let zpool = dir.0.join("zpool");
        fs::copy(&zfs, &zpool).unwrap();
        let group = Pid::from_raw(i32::MAX).unwrap();
        stuck_calls().push(Stuck {
            group,
            program: zpool.clone(),
            call: NotResponding {
                command: "zpool import -N ployz".to_owned(),
                since: SystemTime::now(),
                in_kernel: true,
            },
        });

        let error = run(&zfs, &["list"], Deadline::Listing).await.unwrap_err();

        let call = not_responding(&error).unwrap();
        assert_eq!(call.command, "zpool import -N ployz");
        assert!(call.in_kernel);
        stuck_calls().retain(|stuck| stuck.group != group);
        assert_eq!(
            run(&zfs, &["list"], Deadline::Listing)
                .await
                .unwrap()
                .stdout,
            b"listed\n"
        );
    }

    #[tokio::test]
    async fn a_call_within_its_deadline_keeps_its_output() {
        let dir = crate::test_dir::TestDir::new("host-command-answered");
        let zfs = program(&dir.0, "echo out; echo err >&2; exit 3");

        let output = run(&zfs, &[], Deadline::Listing).await.unwrap();

        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
    }
}
