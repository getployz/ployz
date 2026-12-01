//! The manifest as Ployz Cloud serves it at `/api/cli/manifest`. Kept apart from the
//! command model so a Cloud field can change without touching clap or the runners.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Manifest {
    pub(super) format: u32,
    pub(super) revision: String,
    pub(super) commands: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Entry {
    pub(super) name: String,
    pub(super) path: Vec<String>,
    pub(super) about: String,
    /// A short label for people; absent from a Cloud that predates it.
    #[serde(default)]
    pub(super) title: Option<String>,
    /// Whether the same call made again changes nothing more; absent from a Cloud
    /// that predates it, so `kind` stands in.
    #[serde(default)]
    pub(super) idempotent: Option<bool>,
    /// Whether it reaches past Ployz, such as an address on the internet; absent from
    /// a Cloud that predates it.
    #[serde(default)]
    pub(super) open_world: Option<bool>,
    #[serde(default)]
    pub(super) examples: Vec<String>,
    pub(super) kind: Kind,
    pub(super) gate: Gate,
    /// Absent from a Cloud that predates it; the gate stands in.
    #[serde(default)]
    pub(super) removes: Option<bool>,
    /// The permission it needs, as Cloud names it; absent from a Cloud that predates it.
    #[serde(default)]
    pub(super) requires: Option<String>,
    pub(super) agents: bool,
    #[serde(default)]
    pub(super) positional: Vec<String>,
    pub(super) input: Value,
    pub(super) output: Value,
    pub(super) render: Render,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Read,
    Write,
    /// A kind from a newer Cloud than this Ployz: the command isn't offered.
    #[serde(other)]
    Unrecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Gate {
    Never,
    Ask,
    /// A gate from a newer Cloud than this Ployz, which asks.
    #[serde(other)]
    Unrecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Render {
    Table,
    Record,
    Message,
    /// A render from a newer Cloud than this Ployz, which prints as a record.
    #[serde(other)]
    Unrecognized,
}

/// What the cache file beside the config holds: the manifest as served, and the
/// Cloud it came from so a cache for one Cloud never answers for another.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Cached {
    pub(super) cloud: String,
    pub(super) manifest: Manifest,
}

/// One run's reply: `output` as the entry's output schema shapes it, and the
/// sentence a `message` render prints.
#[derive(Debug, Deserialize)]
pub(crate) struct Ran {
    pub(crate) output: Value,
    #[serde(default)]
    pub(crate) message: Option<String>,
}
