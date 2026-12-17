use ployz_core::{
    BatonAsk, BatonHandRequest, ContainerWant, CopyRotation, DeploymentLogId,
    EnsureContainerRequest, MachineId, QualifiedService, RunTarget, ServiceVolumeGraph,
    VolumeOrigin,
    baton::{
        BatonHanded, BatonReceipt, KeptBaton, Landing, MachineIds, Mount, Number, Pass, Proof,
        Record, To,
    },
    error_chain::inline,
};
use ployz_decide::baton::{Begin, Steps, Take, TakeRefused, begin_pass, end_pass, leaving, take};

use super::{RECORDS, refused};
use crate::{
    docker::baton_gate::named_volumes,
    machine::local_machine::{Admit, Error, LocalMachine},
    sealing_key::SealingKey,
};

impl LocalMachine {
    /// One step of a Baton across Servers.
    ///
    /// # Errors
    /// [`crate::docker::Error::BatonRefused`] naming why the step may not happen, and the
    /// error of a read or write that failed.
    pub async fn baton_hand(&self, request: BatonHandRequest) -> Result<BatonHanded, Error> {
        let key = self
            .held_sealing_key(self.record().phase())
            .ok_or_else(|| {
                refused("this Server holds no Sealing Key, so it can't hand a Baton on".to_owned())
            })?;
        match request.ask {
            BatonAsk::Pass {
                volume,
                number,
                to,
                run,
                successor,
                back,
                signed,
            } => {
                self.hand_pass(
                    &key,
                    (volume, back, signed.as_deref()),
                    Pass {
                        number,
                        to: To::Machine(to),
                        run,
                        volumes: successor,
                        signed: false,
                    },
                )
                .await
            }
            BatonAsk::Take { receipt, lands } => self.hand_take(&key, receipt, lands).await,
            BatonAsk::Confirm { .. } => Err(refused(
                "This Server never starts a Volume's service past a writer it can't prove stopped. Reconnect the Server that writes it and try again, move it with ployz volume move, or restore a backup into a new Volume."
                    .to_owned(),
            )),
            BatonAsk::Retire { step } => self.hand_retire(&step).await,
            BatonAsk::Recheck { birth } => Ok(BatonHanded::Rechecked {
                left: self.recheck_marks(&birth).await?,
            }),
        }
    }

    async fn hand_pass(
        &self,
        key: &SealingKey,
        (volume, back, signed): (VolumeOrigin, bool, Option<&EnsureContainerRequest>),
        pass: Pass<MachineIds>,
    ) -> Result<BatonHanded, Error> {
        let containers = self.docker()?;
        let lifecycle = containers.lifecycle();
        let _records = RECORDS.lock().await;
        let batons = lifecycle.batons().await?;
        let Some(KeptBaton { birth, record }) = batons
            .iter()
            .find(|kept| {
                named_volumes(&kept.record)
                    .iter()
                    .any(|mount| mount.volume == volume)
                    || matches!(&kept.record, Record::Passed(passed)
                        if passed.gave.contains(&volume))
            })
            .cloned()
        else {
            return Err(refused(format!(
                "no Baton on this Server names Volume {volume}"
            )));
        };
        let mut passing = match begin_pass(Some(&record), &pass) {
            Ok(Begin::Passing(passing)) => passing,
            Ok(Begin::Answer(Record::Passed(passed))) => {
                return self.passed(key, birth, &passed);
            }
            Ok(Begin::Answer(_)) => {
                return Err(refused(format!(
                    "the pass of Baton number {} failed here; the run goes back",
                    pass.number.0
                )));
            }
            Err(refusal) => {
                return Err(refused(format!("the Baton couldn't pass: {refusal:?}")));
            }
        };
        if !back && !passing.held.started.is_empty() {
            return Err(refused(format!(
                "Baton number {} still has a copy started on it; deploy again",
                pass.number.0
            )));
        }
        if !back {
            self.refuse_unsigned_successor(signed, &passing.held, &pass.volumes)
                .await?;
            passing.pass.signed = true;
        }
        if back && passing.held.served {
            return Err(refused(format!(
                "Baton number {} has a copy here that took traffic, so it stays here; deploy again",
                pass.number.0
            )));
        }
        if back && !passing.held.started.is_empty() {
            let started = passing.held.started.iter().map(|s| s.container).collect();
            let rotations = containers.observation().rotations(started).await?;
            if rotations
                .values()
                .any(|rotation| matches!(rotation, CopyRotation::In | CopyRotation::Held(_)))
            {
                return Err(refused(format!(
                    "Baton number {} has a copy here that took traffic, so it stays here; deploy again",
                    pass.number.0
                )));
            }
        }
        let origins: Vec<VolumeOrigin> = passing.held.volumes.iter().map(|m| m.volume).collect();
        let names = self
            .roots_of(
                &lifecycle.every_governed().await?,
                &birth.namespace,
                &origins,
            )
            .await?;
        for (successor, mine) in pass.volumes.iter().zip(&passing.held.volumes) {
            if back {
                continue;
            }
            let Some((_, name)) = names.iter().find(|(origin, _)| *origin == mine.volume) else {
                return Err(refused(format!(
                    "no Container on this Server mounts Volume {}",
                    mine.volume
                )));
            };
            let unwritten = match successor.point {
                Some(point) => self
                    .take_and_prune(name, None, vec![point])
                    .await
                    .ok()
                    .and_then(|taken| taken.unwritten),
                None => None,
            };
            if successor.point.is_none() || successor.point != unwritten {
                return Err(refused(format!(
                    "Volume {name} was written after the point this pass names; pull it again"
                )));
            }
        }
        lifecycle
            .keep_baton(&birth, &Record::Passing(passing.clone()))
            .await?;
        let leaving = leaving(&passing);
        let steps = match lifecycle
            .active_on(
                &names
                    .iter()
                    .map(|(_, name)| name.clone())
                    .collect::<Vec<_>>(),
                None,
            )
            .await
        {
            Ok(active) if active.is_empty() => {
                let mut steps = Steps::Done { newest: Vec::new() };
                for (_, name) in names.iter().filter(|(origin, _)| leaving.contains(origin)) {
                    if let Err(error) = self.set_readonly(name, true).await {
                        tracing::warn!(volume = %name, error = %inline(&error), "a pass couldn't set a leaving Volume read-only");
                        steps = Steps::Failed { stopped: true };
                        break;
                    }
                }
                steps
            }
            Ok(active) => {
                tracing::warn!(?active, "a pass found copies still running");
                Steps::Failed { stopped: false }
            }
            Err(error) => {
                tracing::warn!(error = %inline(&error), "a pass couldn't list what runs");
                Steps::Failed { stopped: false }
            }
        };
        let ended = end_pass(&passing, &steps);
        lifecycle.keep_baton(&birth, &ended).await?;
        tracing::info!(?birth, ?steps, "passed the Baton to another Server");
        match ended {
            Record::Passed(passed) => self.passed(key, birth, &passed),
            Record::Held(_) | Record::Passing(_) => Err(refused(format!(
                "the pass of Baton number {} failed here; the run goes back",
                pass.number.0
            ))),
        }
    }

    fn passed(
        &self,
        key: &SealingKey,
        birth: ployz_core::baton::ServiceBirth,
        passed: &ployz_core::baton::Passed<MachineIds>,
    ) -> Result<BatonHanded, Error> {
        let receipt = passed
            .receipt()
            .and_then(|receipt| key.receipt(birth, receipt))
            .ok_or_else(|| refused("the pass made no receipt".to_owned()))?;
        Ok(BatonHanded::Passed { receipt })
    }

    async fn refuse_unsigned_successor(
        &self,
        signed: Option<&EnsureContainerRequest>,
        held: &ployz_core::baton::Held<MachineIds>,
        successor: &[Mount<MachineIds>],
    ) -> Result<(), Error> {
        let Some(signed) = signed else {
            return Err(refused(
                "a move to another Server carries the version it starts there".to_owned(),
            ));
        };
        let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &signed.want
        else {
            return Err(refused(
                "a move to another Server carries the new Container it starts".to_owned(),
            ));
        };
        self.admit_spec(
            &signed.want,
            None,
            &signed.versions,
            Admit::CheckWithoutPull,
        )
        .await
        .map_err(|error| {
            refused(format!(
                "a move to another Server needs a version a person signed: {}",
                inline(&error)
            ))
        })?;
        let service =
            QualifiedService::new(new.slot.namespace.clone(), new.resolved_spec.name.clone());
        if let Some(moved) = held.service.as_ref().filter(|moved| **moved != service) {
            return Err(refused(format!(
                "{service} isn't {moved}, whose data this is; a rename and a move go in separate deploys"
            )));
        }
        if successor.len() != held.volumes.len() {
            return Err(refused(format!(
                "the move names {} Volumes for the {} this Server holds",
                successor.len(),
                held.volumes.len()
            )));
        }
        let lifecycle = self.docker()?.lifecycle();
        let mut kept = Vec::new();
        for governed in lifecycle.every_governed().await? {
            if governed.service == service
                && let Some(spec) = lifecycle.kept_spec(&governed.container).await?
            {
                kept.push(spec);
            }
        }
        let kept: Vec<&ServiceVolumeGraph> =
            kept.iter().map(|spec| &**spec.volume_graph()).collect();
        for (to, from) in successor.iter().zip(&held.volumes) {
            moved_as_signed(
                new.resolved_spec.volume_graph(),
                &kept,
                (&from.volume, &to.volume),
            )
            .map_err(|why| refused(format!("the version {service} starts with {why}")))?;
        }
        Ok(())
    }

    async fn hand_take(
        &self,
        key: &SealingKey,
        receipt: BatonReceipt,
        lands: Vec<Landing>,
    ) -> Result<BatonHanded, Error> {
        if !key.made_receipt(&receipt) {
            return Err(refused(
                "no Server of this Cluster made that receipt".to_owned(),
            ));
        }
        let me: MachineId = self.record().id();
        let carried = &receipt.receipt;
        if !carried.signed && !lands.is_empty() {
            return Err(refused(
                "a Mirror lands only under a version a person signed".to_owned(),
            ));
        }
        for landing in &lands {
            let named = carried
                .volumes
                .iter()
                .any(|mount| mount.volume == landing.origin && mount.point == Some(landing.point));
            if !named {
                return Err(refused(format!(
                    "the receipt doesn't name Volume {} at snapshot {}",
                    landing.into, landing.point
                )));
            }
        }
        let containers = self.docker()?;
        let lifecycle = containers.lifecycle();
        let landed: Vec<VolumeOrigin> = lands.iter().map(|landing| landing.origin).collect();
        let here: Vec<VolumeOrigin> = carried
            .volumes
            .iter()
            .map(|mount| mount.volume)
            .filter(|volume| !landed.contains(volume))
            .collect();
        let _records = RECORDS.lock().await;
        let batons = lifecycle.batons().await?;
        let record = batons
            .iter()
            .find(|kept| kept.birth == receipt.birth)
            .map(|kept| kept.record.clone());
        let asked = Take {
            proof: Proof::Receipt(carried.clone()),
            run: carried.run.clone(),
            me,
            service: None,
        };
        let number = match take(record.as_ref(), &asked) {
            Ok(held) => {
                lifecycle
                    .keep_baton(&receipt.birth, &Record::Held(held.clone()))
                    .await?;
                held.number
            }
            Err(TakeRefused::Holds { number })
                if taken_by(record.as_ref(), carried.number.next(), &carried.run) =>
            {
                if record
                    .as_ref()
                    .and_then(Record::held)
                    .is_some_and(|held| !held.started.is_empty())
                {
                    return Ok(BatonHanded::Taken { number });
                }
                number
            }
            Err(refusal) => {
                return Err(refused(format!("the Baton couldn't be taken: {refusal:?}")));
            }
        };
        // The lock stays held until the roots are writable, so a pass back waits for them
        // and leaves each read-only, never one a take still lands behind it.
        for landing in &lands {
            self.plugin
                .call::<()>(crate::volume_copy::MIRROR_LAND_ROUTE, landing)
                .await?;
        }
        for (_, name) in self
            .roots_of(
                &lifecycle.every_governed().await?,
                &receipt.birth.namespace,
                &here,
            )
            .await?
        {
            self.set_readonly(&name, false).await?;
        }
        tracing::info!(birth = ?receipt.birth, number = number.0, "took the Baton from another Server");
        Ok(BatonHanded::Taken { number })
    }
}

/// Why `new`, the graph of the version a move starts, doesn't carry the data of `held`
/// into `successor`: it must mount `successor` with the birth a move mints from `held`,
/// so a version a person signed with a new, empty Volume never gets the old data, and
/// mount it where one of the `kept` versions on this Server mounts `held`.
fn moved_as_signed(
    new: &ServiceVolumeGraph,
    kept: &[&ServiceVolumeGraph],
    (held, successor): (&VolumeOrigin, &VolumeOrigin),
) -> Result<(), String> {
    let Some(birth) = new
        .mounted_volumes()
        .filter_map(|volume| volume.source.birth())
        .find(|birth| VolumeOrigin::of(birth).ok().as_ref() == Some(successor))
    else {
        return Err(format!("doesn't mount Volume {successor}"));
    };
    if !birth.continues(held) {
        return Err(
            "was approved with a new, empty volume, not with its data moving there; approve the move to move it"
                .to_owned(),
        );
    }
    if !kept
        .iter()
        .any(|kept| kept.mounts_alike(held, new, successor))
    {
        return Err(format!(
            "doesn't mount Volume {successor} where this Server's copy mounts {held}"
        ));
    }
    Ok(())
}

fn taken_by(record: Option<&Record<MachineIds>>, number: Number, run: &DeploymentLogId) -> bool {
    record
        .and_then(Record::held)
        .is_some_and(|held| held.number == number && held.owner == *run)
}

#[cfg(test)]
mod tests {
    use ployz_core::{BirthNonce, RequestedServiceSpec, VolumeBirth, VolumeOrigin};
    use serde_json::json;

    use super::moved_as_signed;

    #[tokio::test]
    async fn a_confirmation_is_refused_for_good_before_opening_the_signed_step() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::machine::test_support::founder(dir.path(), "local");
        let owner = crate::machine::RecordOwner::spawn(store).unwrap();
        let machine = super::LocalMachine::new(owner.clone());
        let request = super::BatonHandRequest {
            ask: super::BatonAsk::Confirm {
                step: serde_json::from_value(json!({"body": "{}", "signatures": []})).unwrap(),
            },
        };
        let refused = machine.baton_hand(request).await.unwrap_err();
        let super::Error::Docker(refused @ crate::docker::Error::BatonRefused(_)) = refused else {
            panic!("{refused:?}");
        };
        assert_eq!(refused.rpc_code(), ployz_core::RpcErrorCode::Conflict);
        assert_eq!(refused.rpc_code().retry(), ployz_core::Retry::Never);
        owner.close().await.unwrap();
    }

    /// A pass back from a Server whose take landed a root, but no Container ever
    /// mounted it, leaves that root read-only: Docker hides a landed root until a
    /// Create takes it up, so no Container or Docker list names it. With no root of
    /// the Volume here, as after a take cut before its landing, the pass still goes
    /// back. A root whose origin can't be read refuses the pass and keeps the Baton.
    #[tokio::test]
    async fn a_pass_back_leaves_a_landed_root_no_container_mounted_read_only() {
        use ployz_core::{
            DeploymentLogId, MachineId, Namespace, SnapshotGuid,
            authority::Timestamp,
            baton::{BatonHanded, Held, Mount, Number, Record, ServiceBirth},
        };

        use crate::volume_copy::{READONLY_ROUTE, STORAGE_INSPECT_ROUTE, VOLUME_INSPECT_ROUTE};

        let landed = VolumeOrigin::parse(&"3".repeat(64)).unwrap();
        let root = json!({"copy": {"kind": "root", "readonly": false, "epoch": 0,
            "newest": null, "origin": landed}});
        for (case, roots, inspect, passed, readonly) in [
            (
                "landed root",
                json!({"app_pgdata-3": 1024}),
                Some(root.clone()),
                true,
                vec![json!({"name": "app_pgdata-3", "readonly": true})],
            ),
            ("no root yet", json!({}), Some(root.clone()), true, vec![]),
            (
                "origin unread",
                json!({"app_pgdata-3": 1024}),
                None,
                false,
                vec![],
            ),
        ] {
            let fixture = crate::machine::local_machine::rule_grant::tests::fixture().await;
            let dir = tempfile::tempdir().unwrap();
            let (runtime, _docker) =
                crate::docker::test_support::fake_runtime_with(Default::default()).await;
            let birth = ServiceBirth {
                namespace: Namespace::parse("app").unwrap(),
                made_at: Timestamp::from_millis(1).unwrap(),
                nonce: BirthNonce::from_bytes([3; 16]),
            };
            let held = Held {
                never_started: false,
                number: Number(5),
                branch: None,
                owner: DeploymentLogId::parse("r1").unwrap(),
                volumes: vec![Mount {
                    volume: landed,
                    point: Some(SnapshotGuid::new(7)),
                }],
                started: Vec::new(),
                skipped: Vec::new(),
                fault: None,
                served: false,
                service: None,
                moved: true,
            };
            runtime
                .lifecycle()
                .keep_baton(&birth, &Record::Held(held))
                .await
                .unwrap();
            let plugin = crate::storage::test_support::FakePlugin::default();
            plugin.reply(
                STORAGE_INSPECT_ROUTE,
                json!({"Ok": {
                "backing": {"type": "fixed", "pool_size_bytes": 4_294_967_296_u64},
                "unmanaged_used_bytes": 0, "volumes": roots, "slot_bound_bytes": 0}}),
            );
            if let Some(inspect) = inspect {
                plugin.reply(VOLUME_INSPECT_ROUTE, json!({"Ok": inspect}));
            }
            plugin.reply(READONLY_ROUTE, json!({"Ok": null}));
            let (served, _server) = plugin.serve(dir.path());
            let machine = fixture
                .machine
                .clone()
                .with_containers(Some(runtime.clone()))
                .with_plugin(served);
            let answer = machine
                .baton_hand(super::BatonHandRequest {
                    ask: super::BatonAsk::Pass {
                        volume: landed,
                        number: Number(5),
                        to: MachineId::random(),
                        run: DeploymentLogId::parse("r1").unwrap(),
                        successor: vec![Mount {
                            volume: VolumeOrigin::parse(&"2".repeat(64)).unwrap(),
                            point: Some(SnapshotGuid::new(7)),
                        }],
                        back: true,
                        signed: None,
                    },
                })
                .await;
            assert_eq!(
                matches!(answer, Ok(BatonHanded::Passed { .. })),
                passed,
                "{case}: {answer:?}"
            );
            let set: Vec<serde_json::Value> = plugin
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|(route, _)| route == READONLY_ROUTE)
                .map(|(_, request)| request.clone())
                .collect();
            assert_eq!(set, readonly, "{case}");
            let kept = runtime.lifecycle().batons().await.unwrap();
            let [kept] = kept.as_slice() else {
                panic!("{case}: {kept:?}");
            };
            assert_eq!(kept.record.held().is_some(), !passed, "{case}: {kept:?}");
        }
    }

    fn birth(nonce: BirthNonce) -> VolumeBirth {
        serde_json::from_value(json!({"namespace": "app", "name": "data",
            "made_at": 1_762_178_640_000_u64, "nonce": nonce}))
        .unwrap()
    }

    fn spec(birth: &VolumeBirth, target: &str) -> RequestedServiceSpec {
        serde_json::from_value(json!({
            "name": "db",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "postgres:17", "pull_policy": "missing" },
            "volumes": [{ "reference": "data", "source": { "kind": "provisioned",
                "name": "data", "maximum_bytes": 1_073_741_824_u64, "birth": birth } }],
            "mounts": [{ "volume": "data", "target": target }],
        }))
        .unwrap()
    }

    #[test]
    fn a_version_signed_with_a_new_empty_volume_never_gets_the_old_data_on_a_move() {
        let held = birth(BirthNonce::from_bytes([1; 16]));
        let origin = VolumeOrigin::of(&held).unwrap();
        let kept = spec(&held, "/var/lib/postgresql/data");
        let kept = [kept.volume_graph()];
        let moved = birth(VolumeBirth::moved_nonce(&origin));
        let empty = birth(BirthNonce::from_bytes([2; 16]));
        let carries = |successor: &VolumeBirth, target: &str| {
            moved_as_signed(
                spec(successor, target).volume_graph(),
                &kept,
                (&origin, &VolumeOrigin::of(successor).unwrap()),
            )
        };

        assert_eq!(carries(&moved, "/var/lib/postgresql/data"), Ok(()));
        assert!(carries(&empty, "/var/lib/postgresql/data").is_err());
        assert!(carries(&moved, "/srv").is_err());
    }
}
