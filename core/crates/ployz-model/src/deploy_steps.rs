//! A Deployment's steps: when each phase of its Deploy started and ended, so a slow one
//! shows in `ployz deployment show`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ServiceName;

/// One phase of a Deploy, in the order a Deploy reaches them, work or a wait. Whoever
/// does it records it as it starts and ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum StepName {
    Queued,
    Receiving,
    FetchingSource,
    Preparing,
    Uploading,
    StartingBuilder,
    Building,
    Planning,
    DeliveringImage,
    PullingImages,
    Starting,
    HealthCheck,
    WaitingForNewRoutes,
    WaitingForSwitch,
    SwitchingTraffic,
    WaitingForOldRoutes,
    StoppingOld,
    CheckingIngress,
    Recording,
    /// A move pulls a stateful Service's data onto its new Server while it still runs.
    CatchingUp,
    /// A move's gap: from the old copy's stop until the new copy serves.
    Moving,
    /// A step introduced after this build.
    #[serde(other)]
    Unrecognized,
}

impl StepName {
    pub const ALL: [Self; 21] = [
        Self::Queued,
        Self::Receiving,
        Self::FetchingSource,
        Self::Preparing,
        Self::Uploading,
        Self::StartingBuilder,
        Self::Building,
        Self::Planning,
        Self::DeliveringImage,
        Self::PullingImages,
        Self::Starting,
        Self::HealthCheck,
        Self::WaitingForNewRoutes,
        Self::WaitingForSwitch,
        Self::SwitchingTraffic,
        Self::WaitingForOldRoutes,
        Self::StoppingOld,
        Self::CheckingIngress,
        Self::Recording,
        Self::CatchingUp,
        Self::Moving,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Receiving => "receiving",
            Self::FetchingSource => "fetching_source",
            Self::Preparing => "preparing",
            Self::Uploading => "uploading",
            Self::StartingBuilder => "starting_builder",
            Self::Building => "building",
            Self::Planning => "planning",
            Self::DeliveringImage => "delivering_image",
            Self::PullingImages => "pulling_images",
            Self::Starting => "starting",
            Self::HealthCheck => "health_check",
            Self::WaitingForNewRoutes => "waiting_for_new_routes",
            Self::WaitingForSwitch => "waiting_for_switch",
            Self::SwitchingTraffic => "switching_traffic",
            Self::WaitingForOldRoutes => "waiting_for_old_routes",
            Self::StoppingOld => "stopping_old",
            Self::CheckingIngress => "checking_ingress",
            Self::Recording => "recording",
            Self::CatchingUp => "catching_up",
            Self::Moving => "moving",
            Self::Unrecognized => "unrecognized",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|step| step.as_str() == name)
    }
}

impl std::fmt::Display for StepName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// When one step of a Deployment ran, for one Service or the whole Deploy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DeploymentStep {
    pub name: StepName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub service: Option<ServiceName>,
    /// Unix milliseconds.
    pub started_at: i64,
    /// Unix milliseconds; none while it runs, or when the Deploy stopped in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ended_at: Option<i64>,
}

/// Now, in Unix milliseconds.
#[must_use]
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

type Key = (StepName, Option<ServiceName>);

/// The steps a runner saw, and which changed since it last took them.
#[derive(Debug, Default)]
pub struct Steps {
    steps: BTreeMap<Key, DeploymentStep>,
    changed: BTreeSet<Key>,
}

impl Steps {
    /// Start `name` at `at`. A step that ended runs again from its first start.
    pub fn start(&mut self, name: StepName, service: Option<&ServiceName>, at: i64) {
        let key = (name, service.cloned());
        match self.steps.get_mut(&key) {
            Some(step) if step.ended_at.is_none() => return,
            Some(step) => step.ended_at = None,
            None => {
                self.steps.insert(
                    key.clone(),
                    DeploymentStep {
                        name,
                        service: service.cloned(),
                        started_at: at,
                        ended_at: None,
                    },
                );
            }
        }
        self.changed.insert(key);
    }

    /// End `name` at `at`, if it is running.
    pub fn end(&mut self, name: StepName, service: Option<&ServiceName>, at: i64) {
        let key = (name, service.cloned());
        if let Some(step) = self.steps.get_mut(&key)
            && step.ended_at.is_none()
        {
            step.ended_at = Some(at);
            self.changed.insert(key);
        }
    }

    /// When the last of `name`'s Services ended it, if any did.
    #[must_use]
    pub fn last_ended(&self, name: StepName) -> Option<i64> {
        self.steps
            .values()
            .filter(|step| step.name == name)
            .filter_map(|step| step.ended_at)
            .max()
    }

    /// Whether `name` ever started.
    #[must_use]
    pub fn started(&self, name: StepName, service: Option<&ServiceName>) -> bool {
        self.steps.contains_key(&(name, service.cloned()))
    }

    /// The steps that changed since the last call, emptying the record of changes.
    pub fn take_changed(&mut self) -> Vec<DeploymentStep> {
        std::mem::take(&mut self.changed)
            .into_iter()
            .filter_map(|key| self.steps.get(&key).cloned())
            .collect()
    }
}

#[cfg(test)]
#[path = "deploy_steps_tests.rs"]
mod tests;
