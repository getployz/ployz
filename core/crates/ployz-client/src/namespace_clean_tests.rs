use std::collections::BTreeSet;
use std::sync::Mutex;

use ployz_core::{
    AcquireDeployLeaseRequest, DeployLeaseAcquired, DeployLeaseId, DeployLeaseReleased,
    DeployLeaseRenewed, DeployOutcome, DeploymentLogId, DockerVolumeId, DockerVolumeName,
    ExecutionError, MachineId, Namespace, RpcError,
};
use tokio_util::sync::CancellationToken;

use super::{CleanCalls, CleanError, Removal, run};
use crate::deploy::Approvals;
use crate::deploy::lease::LeaseCalls;

/// One Server holding `old--prod`'s Volumes. `plan` is what removing the Namespace does
/// when read under the clean's lease; `held` is another run's lease there.
struct Fake {
    plan: Removal<()>,
    held: bool,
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
            held: false,
            calls: Mutex::default(),
            confirmed: Mutex::default(),
        }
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
            held_throughout: true,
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
            completed: Vec::new(),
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

async fn clean(fake: &mut Fake) -> Result<DeployOutcome<ExecutionError>, CleanError> {
    let namespace = Namespace::parse("old--prod").unwrap();
    let shown = BTreeSet::from([volume("old--prod_pgdata")]);
    run(fake, &namespace, &shown, &CancellationToken::new()).await
}

#[tokio::test]
async fn clean_deletes_what_was_shown_under_a_lease_taken_before_the_read() {
    let mut fake = Fake::new(&["old--prod_pgdata"], false);
    clean(&mut fake).await.unwrap();
    assert_eq!(fake.calls(), ["acquire", "plan", "confirm", "release"]);
    let carried = fake.confirmed.lock().unwrap().clone();
    assert!(matches!(carried.as_slice(), [Some(_)]), "{carried:?}");
}

#[tokio::test]
async fn clean_changes_nothing_when_the_namespace_changed_after_the_yes() {
    for (what, mut fake) in [
        // A teammate deployed into it: removing it would take their containers too.
        ("a deploy", Fake::new(&["old--prod_pgdata"], true)),
        // A Volume nobody was shown, such as a plain one that skips the Trash.
        (
            "a new volume",
            Fake::new(&["old--prod_pgdata", "old--prod_plain"], false),
        ),
        // The Volume they said yes to is gone.
        ("a gone volume", Fake::new(&[], false)),
    ] {
        let error = clean(&mut fake).await.unwrap_err();
        assert!(matches!(error, CleanError::Changed), "{what}: {error:?}");
        assert_eq!(fake.calls(), ["acquire", "plan", "release"], "{what}");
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
