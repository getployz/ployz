use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::Duration;

use ployz_core::{
    AcquireDeployLeaseRequest, DeployLeaseAcquired, DeployLeaseId, DeployLeaseReleased,
    DeployLeaseRenewed, DeploymentLogId, MachineId, Namespace, RpcError,
};

use super::{Held, LeaseAsk, LeaseCalls, LeaseError, Leases};

#[derive(Default)]
struct Fleet {
    holders: Mutex<BTreeMap<MachineId, (DeploymentLogId, DeployLeaseId)>>,
    down: BTreeSet<MachineId>,
    /// Releases answered `held_throughout: false`, as after a lapse.
    lapsed: BTreeSet<MachineId>,
}

impl LeaseCalls for Fleet {
    async fn acquire(
        &self,
        machine: MachineId,
        request: AcquireDeployLeaseRequest,
    ) -> Result<DeployLeaseAcquired, RpcError> {
        if self.down.contains(&machine) {
            return Err(RpcError::unanswered_target(
                ployz_core::RpcErrorCode::Unavailable,
                "Server did not answer".to_owned(),
            ));
        }
        let mut holders = self.holders.lock().unwrap();
        match holders.get(&machine) {
            Some((holder_run, _)) if *holder_run != request.holder_run => {
                Ok(DeployLeaseAcquired::Held {
                    holder_run: Some(holder_run.clone()),
                    expires_in_seconds: 30,
                })
            }
            _ => {
                let lease_id = DeployLeaseId::random();
                holders.insert(machine, (request.holder_run, lease_id));
                Ok(DeployLeaseAcquired::Granted {
                    lease_id,
                    epoch: 1,
                    expires_in_seconds: 30,
                })
            }
        }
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
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseReleased, RpcError> {
        let mut holders = self.holders.lock().unwrap();
        match holders.get(&machine) {
            Some((_, held)) if *held == lease_id => {
                holders.remove(&machine);
                Ok(DeployLeaseReleased::Released {
                    held_throughout: !self.lapsed.contains(&machine),
                })
            }
            _ => Ok(DeployLeaseReleased::Lost),
        }
    }
}

fn machine(byte: char) -> MachineId {
    MachineId::parse(byte.to_string().repeat(32)).unwrap()
}

fn ask(run: &str) -> LeaseAsk {
    LeaseAsk {
        environment: Namespace::parse("web").unwrap(),
        holder_run: DeploymentLogId::parse(run).unwrap(),
        ttl: Duration::from_secs(30),
        patience: Duration::from_secs(5),
    }
}

#[tokio::test]
async fn a_down_server_is_skipped_and_refuses_a_first_copy_that_could_land_on_it() {
    let (a, b) = (machine('a'), machine('b'));
    let fleet = Fleet {
        down: BTreeSet::from([b]),
        ..Fleet::default()
    };
    let leases = Leases::acquire(&fleet, &ask("deploy-1"), &BTreeSet::from([a, b]))
        .await
        .unwrap();
    assert!(leases.lease(&a).is_some());
    assert_eq!(leases.unreached(), &BTreeSet::from([b]));
    assert_eq!(
        leases
            .first_copy(&BTreeSet::from([a, b]), &BTreeSet::from([a]))
            .unwrap_err()
            .unleased,
        BTreeSet::from([b])
    );
    assert!(
        leases
            .first_copy(&BTreeSet::from([a]), &BTreeSet::from([a]))
            .is_ok()
    );
    assert!(
        leases
            .first_copy(&BTreeSet::from([a]), &BTreeSet::new())
            .is_err(),
        "a candidate whose listing didn't answer refuses the first copy"
    );
}

#[tokio::test(start_paused = true)]
async fn a_run_gives_up_on_a_lease_another_run_keeps_and_releases_its_own() {
    let (a, b) = (machine('a'), machine('b'));
    let fleet = Fleet::default();
    Leases::acquire(&fleet, &ask("deploy-1"), &BTreeSet::from([b]))
        .await
        .unwrap();
    let held = Leases::acquire(&fleet, &ask("deploy-2"), &BTreeSet::from([a, b]))
        .await
        .unwrap_err();
    assert!(
        !fleet.holders.lock().unwrap().contains_key(&a),
        "a run that gives up releases what it took"
    );
    assert!(
        matches!(held, LeaseError::Held { holder_run, .. } if holder_run.as_ref().is_some_and(|run| run.as_str() == "deploy-1"))
    );
}

#[tokio::test]
async fn only_a_lease_held_throughout_reports_its_server_done() {
    let (a, b, c) = (machine('a'), machine('b'), machine('c'));
    let fleet = Fleet {
        lapsed: BTreeSet::from([b]),
        ..Fleet::default()
    };
    let leases = Leases::acquire(&fleet, &ask("deploy-1"), &BTreeSet::from([a, b, c]))
        .await
        .unwrap();
    fleet.holders.lock().unwrap().insert(
        c,
        (
            DeploymentLogId::parse("deploy-2").unwrap(),
            DeployLeaseId::random(),
        ),
    );
    assert_eq!(
        leases.release(&fleet).await,
        BTreeMap::from([
            (a, Held::Throughout),
            (b, Held::Partial),
            (c, Held::Partial)
        ])
    );
}
