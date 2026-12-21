use std::collections::BTreeSet;
use std::sync::Mutex;

use ployz_core::{
    AcquireDeployLeaseRequest, DeployLeaseAcquired, DeployLeaseId, DeployLeaseReleased,
    DeployLeaseRenewed, DeployOperation, DeployOutcome, DeploymentLogId, DockerVolumeId,
    DockerVolumeName, ExecutionError, MachineId, Namespace, RpcError,
};
use tokio_util::sync::CancellationToken;

use super::{CleanCalls, CleanError, Cleaned, Removal, run};
use crate::deploy::Approvals;
use crate::deploy::lease::LeaseCalls;

/// One Server holding `old--prod`'s Volumes. `plan` is what removing the Namespace does
/// when read under the clean's lease; `held` is another run's lease there, `down` a Server
/// that doesn't answer, and `lapsed` a lease that lapsed before the release.
#[derive(Default)]
struct Fake {
    plan: Removal<()>,
    held: bool,
    down: bool,
    lapsed: bool,
    calls: Mutex<Vec<&'static str>>,
    /// The lease each confirm carried to the Server.
    confirmed: Mutex<Vec<Option<ployz_core::DeployLease>>>,
}

impl Fake {
    fn new(volumes: &[&str], more: bool) -> Self {
        Self {
            plan: Removal {
                plan: (),
                volumes: volumes.iter().map(|name| volume(name)).collect(),
                more,
                refused: None,
            },
            ..Self::default()
        }
    }

    fn refusing(reason: &str) -> Self {
        let mut fake = Self::new(&[], false);
        fake.plan.refused = Some(reason.to_owned());
        fake
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }
}

impl LeaseCalls for Fake {
    async fn acquire(
        &self,
        _machine: MachineId,
        _request: AcquireDeployLeaseRequest,
    ) -> Result<DeployLeaseAcquired, RpcError> {
        self.calls.lock().unwrap().push("acquire");
        if self.down {
            return Err(RpcError::unanswered_target(
                ployz_core::RpcErrorCode::Unavailable,
                "Server did not answer".to_owned(),
            ));
        }
        Ok(match self.held {
            true => DeployLeaseAcquired::Held {
                holder_run: None,
                expires_in_seconds: 30,
            },
            false => DeployLeaseAcquired::Granted {
                lease_id: DeployLeaseId::random(),
                epoch: 1,
                expires_in_seconds: 30,
            },
        })
    }

    async fn renew(
        &self,
        _machine: MachineId,
        _lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseRenewed, RpcError> {
        Ok(DeployLeaseRenewed::Renewed {
            expires_in_seconds: 30,
        })
    }

    async fn release(
        &self,
        _machine: MachineId,
        _lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseReleased, RpcError> {
        self.calls.lock().unwrap().push("release");
        Ok(DeployLeaseReleased::Released {
            held_throughout: !self.lapsed,
        })
    }
}

impl CleanCalls for Fake {
    type Plan = ();

    async fn plan(&mut self, _namespace: &Namespace) -> Result<Removal<()>, RpcError> {
        self.calls.lock().unwrap().push("plan");
        Ok(Removal {
            plan: (),
            volumes: self.plan.volumes.clone(),
            more: self.plan.more,
            refused: self.plan.refused.clone(),
        })
    }

    async fn confirm(
        &self,
        _plan: (),
        approvals: Approvals,
        _run: DeploymentLogId,
        _cancellation: &CancellationToken,
    ) -> DeployOutcome<ExecutionError> {
        self.calls.lock().unwrap().push("confirm");
        self.confirmed
            .lock()
            .unwrap()
            .push(approvals.lease(&server()).unwrap());
        DeployOutcome::Success {
            completed: (self.plan.volumes.iter())
                .map(|volume| DeployOperation::RemoveVolume {
                    id: volume.clone().into(),
                })
                .collect(),
            services: Vec::new(),
        }
    }
}

fn server() -> MachineId {
    MachineId::parse("a".repeat(32)).unwrap()
}

fn volume(name: &str) -> DockerVolumeId {
    DockerVolumeId {
        machine_id: server(),
        name: DockerVolumeName::parse(name).unwrap(),
    }
}

/// What a case sets up, how its refusal reads, and the calls it makes.
type Case = (
    &'static str,
    Fake,
    fn(&CleanError) -> bool,
    &'static [&'static str],
);

async fn clean(fake: &mut Fake) -> Result<Cleaned, CleanError> {
    let namespace = Namespace::parse("old--prod").unwrap();
    let shown = BTreeSet::from([volume("old--prod_pgdata")]);
    run(fake, &namespace, &shown, &CancellationToken::new()).await
}

#[tokio::test]
async fn clean_deletes_what_was_shown_under_a_lease_taken_before_the_read() {
    let mut fake = Fake::new(&["old--prod_pgdata"], false);
    let cleaned = clean(&mut fake).await.unwrap();
    assert_eq!(fake.calls(), ["acquire", "plan", "confirm", "release"]);
    let carried = fake.confirmed.lock().unwrap().clone();
    assert!(matches!(carried.as_slice(), [Some(_)]), "{carried:?}");
    assert_eq!(cleaned.removed, [volume("old--prod_pgdata")]);
    assert!(cleaned.partial.is_empty());
}

#[tokio::test]
async fn clean_names_a_server_whose_lease_lapsed_while_it_ran() {
    let mut fake = Fake::new(&["old--prod_pgdata"], false);
    fake.lapsed = true;
    let cleaned = clean(&mut fake).await.unwrap();
    assert_eq!(cleaned.partial, BTreeSet::from([server()]));
}

#[tokio::test]
async fn clean_changes_nothing_when_the_namespace_changed_after_the_yes() {
    let changed: fn(&CleanError) -> bool = |error| matches!(error, CleanError::Changed);
    let unreached: fn(&CleanError) -> bool = |error| matches!(error, CleanError::Unreached { .. });
    let incomplete: fn(&CleanError) -> bool = |error| matches!(error, CleanError::Incomplete(_));
    let down = Fake {
        down: true,
        ..Fake::new(&["old--prod_pgdata"], false)
    };
    let cases: [Case; 5] = [
        // A teammate deployed into it: removing it would take their containers too.
        (
            "a deploy",
            Fake::new(&["old--prod_pgdata"], true),
            changed,
            &["acquire", "plan", "release"],
        ),
        // A Volume nobody was shown, such as a plain one that skips the Trash.
        (
            "a new volume",
            Fake::new(&["old--prod_pgdata", "old--prod_plain"], false),
            changed,
            &["acquire", "plan", "release"],
        ),
        // The Volume they said yes to is gone.
        (
            "a gone volume",
            Fake::new(&[], false),
            changed,
            &["acquire", "plan", "release"],
        ),
        // The Server holding it didn't answer, so nothing there is leased.
        ("an unreached server", down, unreached, &["acquire"]),
        // A Server missed the read under the lease, so the plan deletes nothing it knows of.
        (
            "an incomplete read",
            Fake::refusing("Some Servers didn't answer"),
            incomplete,
            &["acquire", "plan", "release"],
        ),
    ];
    for (what, mut fake, expected, calls) in cases {
        let error = clean(&mut fake).await.unwrap_err();
        assert!(expected(&error), "{what}: {error:?}");
        assert_eq!(fake.calls(), calls, "{what}");
    }
}

#[tokio::test(start_paused = true)]
async fn clean_reads_nothing_while_a_deploy_holds_the_namespace() {
    let mut fake = Fake::new(&["old--prod_pgdata"], false);
    fake.held = true;
    let error = clean(&mut fake).await.unwrap_err();
    assert!(matches!(error, CleanError::Lease(_)), "{error:?}");
    assert!(
        !fake
            .calls()
            .iter()
            .any(|call| *call == "plan" || *call == "confirm")
    );
}
