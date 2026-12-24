//! A Service's status in one word, from what its Servers report, as the agent's
//! status tool words it. The dashboard's canvas words it by a rule of its own.

use ployz_core::ServiceName;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::cloud::{ContainerReport, ContainerState, ContainersAnswer, Health};

/// What runs now, in one word.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ServiceStatus {
    Online,
    /// It runs, but none of its containers serves yet.
    Degraded,
    Crashed,
    /// Nothing runs or crashed, and a Server stopped one of its containers on request.
    Stopped,
    /// It should run and nothing does, or every container exited cleanly.
    NotRunning,
    /// It has never deployed, or has no source to run.
    NotDeployed,
    /// No current evidence says what runs: the Servers can't be reached, are still
    /// answering, or one is missing from the evidence.
    CantReachServers,
    NeedsAServer,
}

/// How one of a Service's containers is doing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Container {
    /// Running and passing its healthcheck, or running without one.
    Serving,
    /// Running, but it has not passed its healthcheck yet, or it gets no requests.
    Running,
    /// Exited with code 0, created, or paused.
    Idle,
    /// Exited after its Server stopped it on request, whatever its exit code.
    Stopped,
    /// Exited with an error, restarting, or any other state.
    Down,
}

/// What the Runtime Watch says of the Servers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Watch {
    /// The Environment has no Server.
    NoServers,
    /// No Server answered.
    Unreachable,
    /// Current evidence. `whole`: no Server is missing from it.
    Observed { whole: bool },
}

/// What a Service's status is decided from.
#[derive(Clone, Copy, Debug)]
pub struct ServiceFacts<'a> {
    /// The Service is new: no Deploy has created it yet.
    pub new: bool,
    /// The Service has no source to run.
    pub empty_source: bool,
    pub watch: Watch,
    /// Its containers in the evidence; `None` when the evidence names none of it.
    pub containers: Option<&'a [Container]>,
}

/// A Service's status. It never guesses: without current evidence it says so.
#[must_use]
pub fn service_status(facts: &ServiceFacts<'_>) -> ServiceStatus {
    // A new Service a failed Deploy still started has containers: say what they do.
    if facts.new && facts.containers.is_none() || facts.empty_source {
        return ServiceStatus::NotDeployed;
    }
    match facts.watch {
        Watch::NoServers => ServiceStatus::NeedsAServer,
        Watch::Unreachable => ServiceStatus::CantReachServers,
        Watch::Observed { whole } => evidence(facts, whole),
    }
}

fn evidence(facts: &ServiceFacts<'_>, whole: bool) -> ServiceStatus {
    let Some(containers) = facts.containers else {
        // A Server missing from the evidence may run it.
        return if whole {
            ServiceStatus::NotRunning
        } else {
            ServiceStatus::CantReachServers
        };
    };
    let running = containers
        .iter()
        .filter(|container| matches!(container, Container::Serving | Container::Running))
        .count();
    if running == 0 {
        return if !whole {
            ServiceStatus::CantReachServers
        } else if containers.contains(&Container::Down) {
            ServiceStatus::Crashed
        } else if containers.contains(&Container::Stopped) {
            ServiceStatus::Stopped
        } else {
            ServiceStatus::NotRunning
        };
    }
    if containers.contains(&Container::Serving) {
        ServiceStatus::Online
    } else {
        ServiceStatus::Degraded
    }
}

/// How each Service with a container in `seen` is running, by name.
#[must_use]
pub fn service_statuses(seen: &ContainersAnswer) -> Vec<(&ServiceName, ServiceStatus)> {
    let watch = watch_of(seen);
    let mut names = seen
        .containers
        .iter()
        .map(|report| &report.service)
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            let counted = seen
                .containers
                .iter()
                .filter(|report| report.service == *name)
                .map(container)
                .collect::<Vec<_>>();
            let status = service_status(&ServiceFacts {
                new: false,
                empty_source: false,
                watch,
                containers: Some(&counted),
            });
            (name, status)
        })
        .collect()
}

fn watch_of(seen: &ContainersAnswer) -> Watch {
    match (
        seen.servers.is_empty(),
        seen.servers.len() == seen.seen.unanswered.len(),
    ) {
        (true, _) => Watch::NoServers,
        (false, true) => Watch::Unreachable,
        (false, false) => Watch::Observed {
            whole: seen.seen.unanswered.is_empty(),
        },
    }
}

/// A container as the canvas counts it.
const fn container(report: &ContainerReport) -> Container {
    match (report.state, report.health, report.exit_code) {
        (ContainerState::Running, _, _) if report.unrouted => Container::Running,
        (ContainerState::Running, None | Some(Health::Healthy), _) => Container::Serving,
        (ContainerState::Running, Some(Health::Starting | Health::Unhealthy), _) => {
            Container::Running
        }
        (ContainerState::Exited, _, _) if report.stopped => Container::Stopped,
        (ContainerState::Exited, _, Some(0))
        | (ContainerState::Created | ContainerState::Paused, _, _) => Container::Idle,
        (ContainerState::Exited | ContainerState::Restarting | ContainerState::Dead, _, _) => {
            Container::Down
        }
    }
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
