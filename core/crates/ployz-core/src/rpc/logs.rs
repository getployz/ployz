use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use ts_rs::TS;

use crate::ContainerId;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LogsOptions {
    pub follow: bool,
    pub tail: i32,
    /// Unix nanoseconds; Docker sees whole seconds and ployzd drops the
    /// earlier output of that second.
    #[serde(default)]
    pub since_nanos: Option<i64>,
    #[serde(default)]
    pub until_unix_seconds: Option<i64>,
}

/// What a live log read follows: one Container's output, or one service on the Machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveLogTarget {
    Container(ContainerId),
    Machine(MachineLogService),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TailLogsRequest {
    pub target: LiveLogTarget,
    pub options: LogsOptions,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum MachineLogService {
    Ployz,
    Docker,
    Corrosion,
}

impl MachineLogService {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ployz => "ployz",
            Self::Docker => "docker",
            Self::Corrosion => "corrosion",
        }
    }
}

impl fmt::Display for MachineLogService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for MachineLogService {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "ployz" => Ok(Self::Ployz),
            "docker" => Ok(Self::Docker),
            "corrosion" => Ok(Self::Corrosion),
            _ => Err("expected ployz, docker, or corrosion"),
        }
    }
}
