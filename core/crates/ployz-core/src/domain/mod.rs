pub mod baton;
mod build_grant;
mod certificate;
mod certificate_policy;
mod data_loss;
mod deploy;
mod device;
mod doors;
mod health_wait;
mod hostname;
#[cfg(not(target_arch = "wasm32"))]
mod hostname_probe;
mod hostname_verdict;
mod image_cleanup;
mod ingress;
mod ingress_login;
mod issuance;
mod machine;
mod management_capability;
mod observation;
mod placement;
mod preview;
pub mod private_dns;
mod resources;
mod rotation;
mod runtime_rows;
mod selector;
mod service_graph;
mod spec;
mod tailscale;
mod tunnel;
mod volume;

pub use build_grant::*;
pub use certificate::*;
pub use certificate_policy::*;
pub use data_loss::*;
pub use deploy::*;
pub use device::*;
pub use doors::*;
pub use health_wait::*;
pub use hostname::*;
#[cfg(not(target_arch = "wasm32"))]
pub use hostname_probe::*;
pub use hostname_verdict::*;
pub use image_cleanup::*;
pub use ingress::*;
pub use ingress_login::*;
pub use issuance::*;
pub use machine::*;
pub use management_capability::*;
pub use observation::*;
pub use placement::*;
pub use preview::*;
pub use resources::*;
pub use rotation::*;
pub use runtime_rows::*;
pub use selector::*;
pub use service_graph::*;
pub use spec::*;
pub use tailscale::*;
pub use tunnel::*;
pub use volume::*;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::MachineId;

/// HTTP path served by the Ingress Proxy to prove Machine reachability.
pub const INGRESS_VERIFY_PATH: &str = "/.ployz-verify";

/// A name lookup result. Duplicate names are a normal observable state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "match", content = "values")]
pub enum NameMatches<T> {
    None,
    One(T),
    Ambiguous {
        #[serde(deserialize_with = "required")]
        first: T,
        #[serde(deserialize_with = "required")]
        second: T,
        rest: Vec<T>,
    },
}

/// Deserialize a field that must be present even when `T` is `Option`. Serde lets a
/// missing `Option` field default to `None` unless the field names its own deserializer.
fn required<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer)
}

impl<T> NameMatches<T> {
    #[must_use]
    pub fn from_matches(matches: Vec<T>) -> Self {
        let mut matches = matches.into_iter();
        let Some(first) = matches.next() else {
            return Self::None;
        };
        match matches.next() {
            None => Self::One(first),
            Some(second) => Self::Ambiguous {
                first,
                second,
                rest: matches.collect(),
            },
        }
    }

    /// Candidates in their original observation order.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        let (first, second, rest) = match self {
            Self::None => (None, None, &[][..]),
            Self::One(first) => (Some(first), None, &[][..]),
            Self::Ambiguous {
                first,
                second,
                rest,
            } => (Some(first), Some(second), rest.as_slice()),
        };
        first.into_iter().chain(second).chain(rest)
    }
}

/// A successful response from one fan-out target.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineSuccess<T> {
    pub machine_id: MachineId,
    pub value: T,
}

/// A typed failure returned for one fan-out target.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineFailure<E> {
    pub machine_id: MachineId,
    pub error: E,
}

/// All outcomes observed during a fan-out operation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(bound(
    serialize = "T: Serialize, E: Serialize",
    deserialize = "T: Deserialize<'de>, E: Deserialize<'de>"
))]
#[derive(TS)]
pub struct PartialResult<T, E> {
    #[serde(default)]
    pub successes: Vec<MachineSuccess<T>>,
    #[serde(default)]
    pub failures: Vec<MachineFailure<E>>,
    /// Targets selected by the entry Machine that produced no terminal response.
    #[serde(default)]
    pub omissions: Vec<MachineId>,
}

impl<T, E> PartialResult<T, E> {
    /// No target has answered yet.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            successes: Vec::new(),
            failures: Vec::new(),
            omissions: Vec::new(),
        }
    }

    /// Keep one target's outcome: a failure, an answer, or none, which is an omission.
    pub fn record(&mut self, machine_id: MachineId, outcome: Result<Option<T>, E>) {
        match outcome {
            Ok(Some(value)) => self.successes.push(MachineSuccess { machine_id, value }),
            Ok(None) => self.omissions.push(machine_id),
            Err(error) => self.failures.push(MachineFailure { machine_id, error }),
        }
    }

    #[must_use]
    pub fn all_targets_succeeded(&self) -> bool {
        self.failures.is_empty() && self.omissions.is_empty()
    }
}
