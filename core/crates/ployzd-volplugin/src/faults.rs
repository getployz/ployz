//! Fault injection for verify-cluster.
#![cfg_attr(
    not(feature = "verify-faults"),
    expect(
        dead_code,
        reason = "Without verify-faults no fault fires, so nothing reads where one would."
    )
)]

#[cfg(feature = "verify-faults")]
pub use enabled::{PATH_ENV, apply, check, kill_inside, leak_memory, slow};

/// Where a fault fires: a verb by the name a fault file gives it.
#[derive(Clone, Copy, Debug)]
pub enum Point {
    Verb(&'static str),
}

impl Point {
    fn name(self) -> &'static str {
        match self {
            Self::Verb(verb) => verb,
        }
    }
}

/// What a slow-disk or slow-Docker Server is slow at: every Config Store write's commit,
/// as a disk slow to fsync makes it, or every Docker Engine call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Slow {
    Fsync,
    Docker,
}

#[cfg(not(feature = "verify-faults"))]
pub async fn slow(_slow: Slow) {}

#[cfg(not(feature = "verify-faults"))]
pub async fn apply(_point: Point) {}

#[cfg(not(feature = "verify-faults"))]
pub fn kill_inside(_point: Point) {}

#[cfg(not(feature = "verify-faults"))]
pub fn leak_memory() {}

#[cfg(not(feature = "verify-faults"))]
pub fn check() -> std::io::Result<()> {
    Ok(())
}

#[cfg(feature = "verify-faults")]
mod enabled {
    use std::{
        io,
        path::{Path, PathBuf},
        str::FromStr,
        time::Duration,
    };

    use ployz_core::MachineLayout;
    use tokio::time::Instant;

    use super::{Point, Slow};

    #[derive(Clone, Copy, Debug)]
    enum Act {
        Delay { secs: u64 },
        Kill,
        KillInside,
        Unanswered,
        Released { by: Release },
    }

    #[derive(Clone, Copy, Debug)]
    enum Release {
        Disarm,
        Limit,
    }

    fn warn(act: Act, verb: &'static str) {
        let (message, secs, by) = match act {
            Act::Delay { secs } => ("fault: delaying switch verb", Some(secs), None),
            Act::Kill => ("fault: killing daemon", None, None),
            Act::KillInside => ("fault: killing daemon inside the effect", None, None),
            Act::Unanswered => ("fault: leaving switch verb unanswered", None, None),
            Act::Released { by } => (
                "fault: releasing switch verb",
                None,
                Some(match by {
                    Release::Disarm => "disarm",
                    Release::Limit => "limit",
                }),
            ),
        };
        tracing::warn!(verb, secs, by = by.map(display), "{message}");
    }

    pub const PATH_ENV: &str = "PLOYZD_FAULT_FILE";
    const POLL: Duration = Duration::from_secs(1);

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) enum FaultPoint {
        DelayRpc { verb: String, secs: u64 },
        KillDaemon { verb: String },
        Unanswered,
        LeakMemory { mib_per_sec: usize },
        Slow { slow: Slow, ms: u64 },
    }

    #[derive(Debug, thiserror::Error)]
    #[error(
        "{0:?} is not a fault point (delay-rpc:<verb>:<secs>, kill-daemon:<verb>, unanswered, leak-memory:<mib-per-sec>, slow-fsync:<ms>, slow-docker:<ms>)"
    )]
    pub(crate) struct FaultParseError(String);

    impl FromStr for FaultPoint {
        type Err = FaultParseError;

        fn from_str(value: &str) -> Result<Self, Self::Err> {
            let malformed = || FaultParseError(value.to_owned());
            let mut parts = value.split(':');
            let fault = match (parts.next(), parts.next(), parts.next(), parts.next()) {
                (Some("delay-rpc"), Some(verb), Some(secs), None) if !verb.is_empty() => {
                    FaultPoint::DelayRpc {
                        verb: verb.to_owned(),
                        secs: secs.parse().map_err(|_| malformed())?,
                    }
                }
                (Some("kill-daemon"), Some(verb), None, None) if !verb.is_empty() => {
                    FaultPoint::KillDaemon {
                        verb: verb.to_owned(),
                    }
                }
                (Some("unanswered"), None, None, None) => FaultPoint::Unanswered,
                (Some(kind @ ("slow-fsync" | "slow-docker")), Some(ms), None, None) => {
                    FaultPoint::Slow {
                        slow: if kind == "slow-fsync" {
                            Slow::Fsync
                        } else {
                            Slow::Docker
                        },
                        ms: ms.parse().ok().filter(|ms| *ms > 0).ok_or_else(malformed)?,
                    }
                }
                (Some("leak-memory"), Some(mib), None, None) => FaultPoint::LeakMemory {
                    mib_per_sec: mib
                        .parse()
                        .ok()
                        .filter(|mib| *mib > 0)
                        .ok_or_else(malformed)?,
                },
                _ => return Err(malformed()),
            };
            Ok(fault)
        }
    }

    fn read(path: &Path) -> io::Result<Option<FaultPoint>> {
        match std::fs::read_to_string(path) {
            Ok(text) => text
                .trim()
                .parse()
                .map(Some)
                .map_err(|error| io::Error::other(format!("{}: {error}", path.display()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn path() -> PathBuf {
        std::env::var_os(PATH_ENV)
            .map_or_else(|| MachineLayout::production().fault_file(), PathBuf::from)
    }

    fn armed() -> Option<FaultPoint> {
        read(&path()).ok().flatten()
    }

    pub fn check() -> io::Result<()> {
        read(&path()).map(|_| ())
    }

    pub async fn apply(point: Point) {
        apply_at(&path(), point).await;
    }

    async fn apply_at(path: &Path, point: Point) {
        let Some(fault) = read(path).ok().flatten() else {
            return;
        };
        let verb = point.name();
        match &fault {
            FaultPoint::DelayRpc { verb: wanted, secs } if wanted == verb => {
                warn(Act::Delay { secs: *secs }, verb);
                let by = hold(path, &fault, Some(Duration::from_secs(*secs))).await;
                warn(Act::Released { by }, verb);
            }
            FaultPoint::KillDaemon { verb: wanted } if wanted == verb => {
                warn(Act::Kill, verb);
                std::process::abort();
            }
            FaultPoint::Unanswered => {
                warn(Act::Unanswered, verb);
                let by = hold(path, &fault, None).await;
                warn(Act::Released { by }, verb);
            }
            FaultPoint::DelayRpc { .. }
            | FaultPoint::KillDaemon { .. }
            | FaultPoint::LeakMemory { .. }
            | FaultPoint::Slow { .. } => {}
        }
    }

    async fn hold(path: &Path, fault: &FaultPoint, limit: Option<Duration>) -> Release {
        let until = limit.map(|limit| Instant::now() + limit);
        loop {
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            if left == Some(Duration::ZERO) {
                return Release::Limit;
            }
            tokio::time::sleep(left.map_or(POLL, |left| left.min(POLL))).await;
            if read(path).ok().flatten().as_ref() != Some(fault) {
                return Release::Disarm;
            }
        }
    }

    pub async fn slow(slow: Slow) {
        slow_at(&path(), slow).await;
    }

    async fn slow_at(path: &Path, slow: Slow) {
        if let Some(FaultPoint::Slow { slow: armed, ms }) = read(path).ok().flatten()
            && armed == slow
        {
            tracing::debug!(?slow, ms, "fault: slowing");
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
    }

    pub fn leak_memory() {
        let Some(FaultPoint::LeakMemory { mib_per_sec }) = armed() else {
            return;
        };
        tracing::warn!(mib_per_sec, "fault: leaking memory");
        std::thread::spawn(move || {
            loop {
                std::mem::forget(vec![1_u8; mib_per_sec << 20]);
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }

    pub fn kill_inside(point: Point) {
        if let Some(FaultPoint::KillDaemon { verb: wanted }) = armed()
            && wanted == point.name()
        {
            warn(Act::KillInside, point.name());
            std::process::abort();
        }
    }
}
