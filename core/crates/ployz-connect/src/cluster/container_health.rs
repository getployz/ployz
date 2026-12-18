use std::future::Future;

use ployz_core::{
    ContainerDetails, ContainerId, HEALTH_POLL_INTERVAL, HealthFailure, HealthPoll,
    InspectContainerRequest, MachineId, MachineTarget, ReadyWait, RpcError, default_monitor, op,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{Call, Client, Deadline};
use crate::transport::TARGET_RPC_TIMEOUT;

#[derive(Debug)]
pub enum HealthWaitError<E> {
    Inspect(E),
    Health(HealthFailure),
}

async fn wait_until_ready<E, F: Future<Output = Result<ContainerDetails, E>>>(
    started: Instant,
    cancellation: &CancellationToken,
    mut inspect: impl FnMut() -> F,
) -> Result<(), HealthWaitError<E>> {
    let mut wait = None;
    loop {
        if cancellation.is_cancelled() {
            return Err(HealthWaitError::Health(HealthFailure::Cancelled));
        }
        let details = inspect().await.map_err(HealthWaitError::Inspect)?;
        let wait = wait.get_or_insert_with(|| {
            ReadyWait::new(
                None,
                default_monitor(details.container.effective_healthcheck.as_ref()),
            )
        });
        let elapsed = started.elapsed();
        let wake = match wait.poll(&details, elapsed).0 {
            HealthPoll::Complete => return Ok(()),
            HealthPoll::PendingUntil(deadline) => deadline,
            HealthPoll::Failed(failure) => return Err(HealthWaitError::Health(failure)),
        };
        tokio::select! {
            () = cancellation.cancelled() => {
                return Err(HealthWaitError::Health(HealthFailure::Cancelled));
            }
            () = tokio::time::sleep_until(started + std::cmp::min(elapsed + HEALTH_POLL_INTERVAL, wake)) => {}
        }
    }
}

impl Client {
    /// Wait for Container `container_id` on `machine_id`, started just now, to be ready.
    pub async fn wait_until_ready(
        &self,
        machine_id: &MachineId,
        container_id: &ContainerId,
        cancellation: &CancellationToken,
    ) -> Result<(), HealthWaitError<RpcError>> {
        let target = MachineTarget::from(machine_id);
        wait_until_ready(Instant::now(), cancellation, || async {
            self.call_shared::<op::InspectContainer>(
                InspectContainerRequest {
                    container_id: *container_id,
                },
                Call::once()
                    .to(&target)
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::transport::rpc_error)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU16, time::Duration};

    use ployz_core::{
        ConfiguredHealthcheck, ContainerRuntimeObservation, DEFAULT_HEALTH_MONITOR,
        HEALTHCHECK_RUNTIME_GRACE, HealthObservation, HealthcheckCommand, HealthcheckSpec,
        HttpHealthcheck, healthcheck_deadline,
    };

    use super::*;
    use crate::connect::test_support::test_machine as machine;

    fn running_on(machine: &ployz_core::Machine, hex: char) -> ployz_core::ContainerObservation {
        let requested = ployz_core::RequestedServiceSpec {
            name: ployz_core::ServiceName::parse("api").unwrap(),
            mode: ployz_core::ServiceMode::Global,
            container: ployz_core::ServiceContainerSpec {
                shared_writes: Default::default(),
                image: "ghcr.io/getployz/api:1".into(),
                command: Vec::new(),
                entrypoint: Vec::new(),
                environment: Default::default(),
                sealed_identity: None,
                labels: Default::default(),
                hostname: None,
                extra_hosts: Vec::new(),
                cap_add: Vec::new(),
                cap_drop: Vec::new(),
                healthcheck: None,
                pull_policy: ployz_core::PullPolicy::Missing,
                init: None,
                user: None,
                working_directory: None,
                tty: false,
                open_stdin: false,
                privileged: false,
                pid_mode: None,
                resources: ployz_core::ContainerResources::default(),
                stop_timeout_secs: None,
                stop_signal: None,
                sysctls: Default::default(),
                network: None,
                restart: ployz_core::RestartPolicy::default(),
            },
            placement: ployz_core::Placement::default(),
            regions: Default::default(),
            rows: Default::default(),
            preferences: None,
            ports: Vec::new(),
            mount_graph: Default::default(),
            pre_deploy: None,
            update: ployz_core::UpdateConfig::default(),
        };
        ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
            rotation: None,
            r#gen: None,
            container_id: ployz_core::ContainerId::parse(hex.to_string().repeat(64)).unwrap(),
            display_name: format!("slot-{hex}"),
            created_at_unix_nanos: 0,
            machine_id: machine.id,
            namespace: ployz_core::Namespace::parse("app").unwrap(),
            kind: ployz_core::ContainerKind::ServiceContainer,
            runtime: ContainerRuntimeObservation::Running {
                health: HealthObservation::Healthy,
            },
            effective_healthcheck: None,
            resolved_spec: requested
                .to_resolved(
                    ployz_core::ServiceId::parse("a".repeat(32)).unwrap(),
                    ployz_core::ResolvedUpdateConfig::default(),
                )
                .expect("volume graph is scoped"),
            address: None,
            labels: Default::default(),
            stopped: false,
            run: None,
            log_driver: None,
            admission: None,
            replaced_by: None,
            handed_off: None,
        })
        .unwrap()
    }

    fn details(
        health: HealthObservation,
        effective_healthcheck: Option<HealthcheckSpec>,
    ) -> ContainerDetails {
        let mut container = running_on(&machine('a', "one"), '1');
        container
            .try_update(|parts| {
                parts.runtime = ContainerRuntimeObservation::Running { health };
                parts.effective_healthcheck = effective_healthcheck;
            })
            .unwrap();
        ContainerDetails {
            container,
            environment: None,
            image_id: None,
            last_check: None,
            run: None,
            last_exit_code: None,
            leaving: false,
        }
    }

    async fn wait(
        observe: impl Fn(Duration) -> ContainerDetails,
    ) -> (Result<(), HealthWaitError<RpcError>>, Duration) {
        let started = Instant::now();
        let result = wait_until_ready(started, &CancellationToken::new(), || {
            std::future::ready(Ok(observe(started.elapsed())))
        })
        .await;
        (result, started.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_container_that_turns_healthy_after_the_serving_wait_is_ready() {
        let (result, waited) = wait(|elapsed| {
            details(
                if elapsed < Duration::from_secs(45) {
                    HealthObservation::Starting
                } else {
                    HealthObservation::Healthy
                },
                None,
            )
        })
        .await;
        assert!(result.is_ok());
        assert_eq!(waited, Duration::from_secs(45));
    }

    #[tokio::test(start_paused = true)]
    async fn a_checked_container_that_recovers_inside_its_runtime_grace_is_ready() {
        let healthcheck = HealthcheckSpec::Configured(ConfiguredHealthcheck {
            test: HealthcheckCommand::parse(["CMD", "true"]).unwrap(),
            interval_millis: None,
            timeout_millis: None,
            start_period_millis: None,
            start_interval_millis: None,
            retries: None,
            deadline_millis: Some(60_000),
        });
        let (result, waited) = wait(|elapsed| {
            details(
                if elapsed < HEALTHCHECK_RUNTIME_GRACE - Duration::from_secs(1) {
                    HealthObservation::Unhealthy
                } else {
                    HealthObservation::Healthy
                },
                Some(healthcheck.clone()),
            )
        })
        .await;
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(waited, HEALTHCHECK_RUNTIME_GRACE - Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn a_container_that_never_passes_fails_at_its_observed_healthcheck_deadline() {
        let healthcheck = HealthcheckSpec::Configured(ConfiguredHealthcheck {
            test: HealthcheckCommand::parse(["CMD", "true"]).unwrap(),
            interval_millis: None,
            timeout_millis: None,
            start_period_millis: None,
            start_interval_millis: None,
            retries: None,
            deadline_millis: Some(60_000),
        });
        let (result, waited) =
            wait(|_| details(HealthObservation::Starting, Some(healthcheck.clone()))).await;
        assert!(matches!(
            result,
            Err(HealthWaitError::Health(HealthFailure::TimedOut { .. }))
        ));
        assert_eq!(waited, Duration::from_secs(60));
    }

    #[tokio::test(start_paused = true)]
    async fn a_container_without_an_observed_healthcheck_waits_out_the_default_deadline() {
        let (result, waited) = wait(|_| details(HealthObservation::Starting, None)).await;
        assert!(matches!(
            result,
            Err(HealthWaitError::Health(HealthFailure::TimedOut { .. }))
        ));
        assert_eq!(waited, healthcheck_deadline(None));
    }

    #[tokio::test(start_paused = true)]
    async fn a_container_without_a_healthcheck_is_ready_once_it_outlives_the_monitor_window() {
        let (result, waited) = wait(|_| details(HealthObservation::NotConfigured, None)).await;
        assert!(result.is_ok());
        assert_eq!(waited, DEFAULT_HEALTH_MONITOR);
    }

    #[tokio::test(start_paused = true)]
    async fn a_container_without_a_healthcheck_that_dies_inside_the_monitor_window_fails() {
        let (result, waited) = wait(|elapsed| {
            let mut details = details(HealthObservation::NotConfigured, None);
            if elapsed >= Duration::from_millis(500) {
                details
                    .container
                    .try_update(|parts| {
                        parts.runtime = ContainerRuntimeObservation::Exited { code: 1 };
                    })
                    .unwrap();
            }
            details
        })
        .await;
        assert!(matches!(
            result,
            Err(HealthWaitError::Health(HealthFailure::Runtime { .. }))
        ));
        assert_eq!(waited, DEFAULT_HEALTH_MONITOR);
    }

    #[tokio::test(start_paused = true)]
    async fn a_container_restarted_between_running_looks_fails_as_restarting() {
        let (result, waited) = wait(|elapsed| {
            let mut details = details(HealthObservation::NotConfigured, None);
            let restarts = i64::try_from(elapsed.as_millis() / 600).unwrap();
            details.run = Some(ployz_core::ContainerRun {
                restart_count: restarts,
                started_at_unix_nanos: restarts,
            });
            details
        })
        .await;
        assert!(matches!(
            result,
            Err(HealthWaitError::Health(HealthFailure::Runtime {
                observation: ContainerRuntimeObservation::Restarting,
                ..
            }))
        ));
        assert_eq!(waited, DEFAULT_HEALTH_MONITOR);
    }

    #[tokio::test(start_paused = true)]
    async fn an_observed_http_healthcheck_sets_the_deadline() {
        let healthcheck = HealthcheckSpec::Http(HttpHealthcheck {
            path: "/health".into(),
            port: NonZeroU16::new(8080).unwrap(),
            timeout_seconds: 300,
        });
        let (result, waited) = wait(|_| {
            details(
                HealthObservation::Unrecognized("probe address unavailable".into()),
                Some(healthcheck.clone()),
            )
        })
        .await;
        assert!(matches!(
            result,
            Err(HealthWaitError::Health(HealthFailure::TimedOut { .. }))
        ));
        assert_eq!(waited, Duration::from_secs(300));
    }
}
