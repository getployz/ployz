//! Runs the host programs the volume plugin and the send server drive: `zfs`, `zpool`,
//! `fallocate` and `stat`.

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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Deadline {
    Within60s,
    Within300s,
}

impl Deadline {
    pub(crate) fn of(args: &[&str]) -> Self {
        match args.first() {
            Some(&("list" | "get" | "status" | "holds")) => Self::Within60s,
            _ => Self::Within300s,
        }
    }

    fn bound(self) -> Duration {
        match self {
            Self::Within60s => Duration::from_secs(60),
            Self::Within300s => Duration::from_secs(300),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{command} has not answered for {}s", seconds_since(*since))]
pub(crate) struct NotResponding {
    pub(crate) command: String,
    pub(crate) since: SystemTime,
    pub(crate) stuck_in_kernel: bool,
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
            stuck_in_kernel: call.stuck_in_kernel,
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

pub(crate) async fn run(program: &Path, args: &[&str], deadline: Deadline) -> io::Result<Output> {
    launch(program, args, deadline, false).await
}

/// [`run`] under `LC_ALL=C`, for output whose wording is judged, which another locale
/// would translate.
pub(crate) async fn run_c(program: &Path, args: &[&str], deadline: Deadline) -> io::Result<Output> {
    launch(program, args, deadline, true).await
}

pub(crate) fn not_responding(error: &io::Error) -> Option<&NotResponding> {
    error.get_ref()?.downcast_ref()
}

pub(crate) fn fencing_call(program: &Path) -> Option<NotResponding> {
    stuck_calls()
        .iter()
        .find(|stuck| fences(&stuck.program, program))
        .map(|stuck| stuck.call.clone())
}

#[cfg(not(test))]
fn fences(_: &Path, _: &Path) -> bool {
    true
}

#[cfg(test)]
fn fences(stuck: &Path, program: &Path) -> bool {
    stuck.parent() == program.parent()
}

fn shown(program: &Path, args: &[&str]) -> String {
    let resume = args.first() == Some(&"send");
    let mut words = vec![program.display().to_string()];
    let mut after_token_flag = false;
    for arg in args {
        words.push(if resume && after_token_flag {
            "<token>".to_owned()
        } else {
            (*arg).to_owned()
        });
        after_token_flag = *arg == "-t";
    }
    words.join(" ")
}

async fn launch(
    program: &Path,
    args: &[&str],
    deadline: Deadline,
    c_locale: bool,
) -> io::Result<Output> {
    let call = NotResponding {
        command: shown(program, args),
        since: SystemTime::now(),
        stuck_in_kernel: false,
    };
    let mut running = spawn(program, args, c_locale, call).await?;
    let collected = tokio::time::timeout(bound(program, deadline), async {
        let child = running
            .child
            .as_mut()
            .expect("the child is held until reaped");
        let mut stdout_pipe = child.stdout.take().expect("stdout is piped");
        let mut stderr_pipe = child.stderr.take().expect("stderr is piped");
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let (read_stdout, read_stderr) = tokio::join!(
            stdout_pipe.read_to_end(&mut stdout),
            stderr_pipe.read_to_end(&mut stderr),
        );
        read_stdout?;
        read_stderr?;
        let status = child.wait().await;
        running.child = None;
        Ok(Output {
            status: status?,
            stdout,
            stderr,
        })
    })
    .await;
    match collected {
        Ok(output) => output,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            running.call.clone(),
        )),
    }
}

/// A child not yet reaped, so its process group id can't be reused.
struct Running {
    child: Option<Child>,
    group: Pid,
    program: PathBuf,
    call: NotResponding,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            kill_and_fence(child, self.group, &self.program, self.call.clone());
        }
    }
}

async fn spawn(
    program: &Path,
    args: &[&str],
    c_locale: bool,
    call: NotResponding,
) -> io::Result<Running> {
    let mut attempt = 0;
    loop {
        #[expect(
            clippy::disallowed_methods,
            reason = "the seam itself: every call through host_command spawns here, under its Deadline and the fence"
        )]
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
        let spawned = {
            let stuck = stuck_calls();
            if let Some(fence) = stuck.iter().find(|stuck| fences(&stuck.program, program)) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, fence.call.clone()));
            }
            command.spawn()
        };
        match spawned {
            // ETXTBSY means exec never started; only that launch error is safe to retry.
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && attempt < 4 => {
                tokio::time::sleep(Duration::from_millis(10 << attempt)).await;
                attempt += 1;
            }
            Err(error) => return Err(error),
            Ok(child) => {
                let group = child
                    .id()
                    .and_then(|id| Pid::from_raw(id.cast_signed()))
                    .expect("a spawned child has a pid");
                return Ok(Running {
                    child: Some(child),
                    group,
                    program: program.to_owned(),
                    call,
                });
            }
        }
    }
}

fn kill_and_fence(mut child: Child, group: Pid, program: &Path, call: NotResponding) {
    {
        let mut stuck = stuck_calls();
        stuck.push(Stuck {
            group,
            program: program.to_owned(),
            call,
        });
        let _ = rustix::process::kill_process_group(group, Signal::KILL);
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    runtime.spawn(async move {
        loop {
            let _ = rustix::process::kill_process_group(group, Signal::KILL);
            let members = Members::of(group);
            if !members.alive {
                break;
            }
            if let Some(stuck) = stuck_calls().iter_mut().find(|stuck| stuck.group == group) {
                stuck.call.stuck_in_kernel = members.stuck_in_kernel;
            }
            tokio::time::sleep(REAP_POLL).await;
        }
        let _ = child.wait().await;
        stuck_calls().retain(|stuck| stuck.group != group);
    });
}

#[derive(Default)]
struct Members {
    alive: bool,
    stuck_in_kernel: bool,
}

impl Members {
    /// A zombie thread-group leader can still have threads blocked in the kernel, so each
    /// thread counts on its own; the unreaped leader pins the group id, so a group of
    /// zombie threads counts as gone.
    fn of(group: Pid) -> Self {
        let Ok(processes) = std::fs::read_dir("/proc") else {
            return Self {
                alive: true,
                stuck_in_kernel: false,
            };
        };
        processes
            .flatten()
            .filter(|process| {
                Stat::read(&process.path().join("stat"))
                    .is_some_and(|stat| stat.process_group == group.as_raw_nonzero().get())
            })
            .flat_map(|process| {
                std::fs::read_dir(process.path().join("task"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|task| Stat::read(&task.path().join("stat")))
            })
            .fold(Self::default(), |members, stat| Self {
                alive: members.alive || !matches!(stat.state.as_str(), "Z" | "X"),
                stuck_in_kernel: members.stuck_in_kernel || stat.state == "D",
            })
    }
}

struct Stat {
    state: String,
    process_group: i32,
}

impl Stat {
    fn read(path: &Path) -> Option<Self> {
        let stat = std::fs::read_to_string(path).ok()?;
        let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
        let state = fields.next()?.to_owned();
        let process_group = fields.nth(1)?.parse().ok()?;
        Some(Self {
            state,
            process_group,
        })
    }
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
        let error = run(&zfs, &["list", "tank"], Deadline::Within60s)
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
    async fn a_hung_resume_send_never_names_its_token() {
        let dir = crate::test_dir::TestDir::new("host-command-token");
        let zfs = program(&dir.0, "exec sleep 600");
        test_bounds::set(&zfs, Duration::from_millis(300));

        let error = run(
            &zfs,
            &["send", "-nvP", "-t", "1-secret-token"],
            Deadline::Within60s,
        )
        .await
        .unwrap_err();
        let fenced = fencing_call(&zfs).expect("the hung call fences its siblings");

        for command in [&not_responding(&error).unwrap().command, &fenced.command] {
            assert_eq!(command, &format!("{} send -nvP -t <token>", zfs.display()));
        }
    }

    #[tokio::test]
    async fn a_cancelled_call_kills_its_helpers() {
        let dir = crate::test_dir::TestDir::new("host-command-cancelled");
        let pids = dir.0.join("pids");
        let zfs = program(
            &dir.0,
            &format!("sleep 600 & echo $! > {}; wait", pids.display()),
        );

        let call = tokio::spawn({
            let zfs = zfs.clone();
            async move { run(&zfs, &["create", "tank/data"], Deadline::Within300s).await }
        });
        for _ in 0..500 {
            if fs::read_to_string(&pids).is_ok_and(|pid| !pid.trim().is_empty()) {
                break;
            }
            // real-wait: the fake writes its helper's pid on the OS's clock.
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        call.abort();
        let _ = call.await;

        let helper = fs::read_to_string(&pids).unwrap();
        for _ in 0..100 {
            if !alive(helper.trim()) {
                break;
            }
            // real-wait: SIGKILLed processes leave /proc on the kernel's clock.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !alive(helper.trim()),
            "the cancelled call's helper still runs"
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
                stuck_in_kernel: true,
            },
        });

        let error = run(&zfs, &["list"], Deadline::Within60s).await.unwrap_err();

        let call = not_responding(&error).unwrap();
        assert_eq!(call.command, "zpool import -N ployz");
        assert!(call.stuck_in_kernel);
        stuck_calls().retain(|stuck| stuck.group != group);
        assert_eq!(
            run(&zfs, &["list"], Deadline::Within60s)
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

        let output = run(&zfs, &[], Deadline::Within60s).await.unwrap();

        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
    }
}
