//! Drain, stop options, rotation, and signed SeedCopy wire types.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{DeploymentLogId, SeedVolumeRequest};

/// The most old copies of one Service a Deploy retires without waiting for every proxy to
/// drop them.
pub const FENCED_RETIREMENTS: usize = 4;

/// How long the Machine keeps a running Container out of ingress before it
/// stops it. Patience, not a safety wait (DESIGN.md bet 6). The
/// Machine does not check that any other Machine's proxy reloaded.
///
/// Invariant: `0 ..= MAX` milliseconds, checked at deserialize. Required on the
/// wire, so the Machine owns no default.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, TS)]
#[serde(try_from = "u32", into = "u32")]
#[ts(type = "number")]
pub struct Drain(u32);

impl Drain {
    pub const NONE: Drain = Drain(0);
    /// What Cloud sends. Mark to Caddy withdrawn on both Machines, worst of 92
    /// observations: 1.41 s unloaded, 2.0 s under CPU load
    /// (evidence/drain/REPORT.md). 3 s is 2.1x and 1.5x those.
    pub const DEFAULT: Drain = Drain(3_000);
    /// What a Deploy sends for an old copy it removes without waiting for every proxy to
    /// drop it.
    pub const FENCED: Drain = Drain(8_000);
    pub const MAX: Drain = Drain(30_000);

    #[must_use]
    pub fn as_duration(self) -> Duration {
        Duration::from_millis(u64::from(self.0))
    }
}

impl TryFrom<u32> for Drain {
    type Error = String;
    fn try_from(millis: u32) -> Result<Self, Self::Error> {
        if millis > Self::MAX.0 {
            return Err(format!(
                "a drain must be at most {} ms; this one is {millis}",
                Self::MAX.0
            ));
        }
        Ok(Self(millis))
    }
}

impl From<Drain> for u32 {
    fn from(drain: Drain) -> Self {
        drain.0
    }
}

/// Docker's own stop options, unchanged in meaning. `u16` on the wire; the
/// handler widens to the `i32` Docker takes.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct StopOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grace_period_seconds: Option<u16>,
}

/// The rotation a `Running` want asks for.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RunRotation {
    /// Write no rotation: a new copy stays Pending, an existing copy keeps its own.
    Pending,
    /// Route the copy once it is healthy. `run` is the run that holds it, when it is Held.
    In {
        run: Option<DeploymentLogId>,
        /// The rotation the caller read; `None` checks nothing.
        expect: Option<crate::CopyRotation>,
    },
}

/// SeedCopy on the source's Writer: a [`SeedVolumeRequest`] an Operator may send, admitted
/// by a Copy step a person signed for exactly this seed. Resent until it converges, as a
/// SeedVolume is; the new Volume lands carrying the step's birth.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SeedCopyRequest {
    pub seed: SeedVolumeRequest,
    /// The Copy step, with the bundle that lists it in its envelope.
    #[ts(as = "crate::authority::Signed<crate::authority::CopyStep>")]
    pub step: crate::authority::Signed<crate::authority::CopyStep>,
}
