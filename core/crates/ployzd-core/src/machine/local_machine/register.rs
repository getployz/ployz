//! Register: admit a joiner, assign its subnet, and publish it to the Cluster.

use ployz_core::authority::{JoinApproval, Member, MismatchField, Signed};
use ployz_core::{RegisterRequest, Registered};

use crate::{machine::LocalMachineRecord, sealing_key::SealingKey};

use super::{
    Error, LocalMachine, RecoveryError, consumption, ingress_doors::DoorsDeclared, join_approval,
};

impl LocalMachine {
    /// Reserve an approved assignment and publish it once the joiner confirms.
    ///
    /// # Errors
    /// Refuses conflicting allocations, invalid approvals or confirmations, and
    /// registrations that cannot be checked against the current directory.
    pub async fn register(&self, request: RegisterRequest) -> Result<Registered, Error> {
        self.finish_members(move |local| async move {
            local.record().require_participating()?;
            if request.assigned_subnet.is_none() {
                return Err(Error::MissingAssignment);
            }
            local.refuse_removed(request.machine_id, request.public_key)?;
            local.refresh_directory().await?;
            local.refuse_removed(request.machine_id, request.public_key)?;
            local.publish_assignment(request).await
        })
        .await
    }

    /// The membership turn covers admission, publication and the protected reply.
    async fn publish_assignment(&self, request: RegisterRequest) -> Result<Registered, Error> {
        let record = self.record();
        admit_joiner(&DoorsDeclared::of(&record), &request)?;
        if record.ever_kept_a_login()
            && !claims(&request, ployz_core::SET_REGISTRY_LOGIN_CAPABILITY)
        {
            return Err(Error::JoinerCannotReadLogins {
                joiner: request.name.clone(),
            });
        }
        let network = record
            .roster_network()
            .ok_or(Error::ClusterNetworkPending)?;
        if record.assignments().is_empty() {
            return Err(Error::NotParticipating);
        }
        let mut assignment = ployz_core::allocate_enrollment(
            &request,
            &ployz_core::EnrollmentSnapshot {
                network,
                machines: Vec::new(),
                doors: Default::default(),
            },
            &[],
        )?;
        let confirmed = record.accepts_machine(&assignment.machine);
        if !confirmed {
            self.give_way_to_a_fresh_approval(&request, &assignment.machine)
                .await?;
        }
        let fresh = match self
            .enter_join(request.machine_id, |stored| {
                stored.matches_registration(&request, network)
            })
            .await?
        {
            join_approval::Entered::Fresh(fresh) => fresh,
            join_approval::Entered::Replayed(stored) => {
                if !confirmed && request.join_confirmation.is_none() {
                    self.redraft_refused_join(
                        &stored,
                        &assignment.machine,
                        network,
                        request.first_key,
                    )
                    .await?;
                }
                return self.replay_join(*stored, &request).await;
            }
        };
        // Read once: the joiner refuses a capsule without the key its approval names, and
        // a consumed join is answered only from what it kept, so it could never join.
        let key = self.held_cluster_key().map_err(|error| {
            if matches!(
                error,
                Error::Recovery(RecoveryError::NotHeld | RecoveryError::HeldAnother { .. })
            ) {
                Error::JoinNeedsClusterKey {
                    joiner: request.name.clone(),
                }
            } else {
                error
            }
        })?;
        let admitted = self
            .approvals
            .unexpired_admissions(ployz_core::authority::Timestamp::now())
            .await?;
        let unpublished = admitted
            .iter()
            .filter(|row| {
                !record
                    .assignments()
                    .iter()
                    .any(|assigned| Member::from(assigned) == Member::from(*row))
            })
            .count();
        record
            .history
            .reserve_join(unpublished)
            .map_err(Error::JoinRecord)?;
        let pending = admitted
            .iter()
            .filter(|joiner| !record.removes_member(joiner.id, Some(joiner.public_key)))
            .map(Member::from);
        let reserved = record
            .assignments()
            .iter()
            .chain(&record.conflicts)
            .map(Member::from);
        require_unused((&assignment.machine).into(), reserved.chain(pending))?;
        let approval = self
            .admit_join(&fresh, &assignment.machine, network, &request)
            .await?;
        if approval.open().map_err(Error::JoinRefused)?.cluster != key.public_key() {
            return Err(Error::JoinRefused(
                ployz_core::authority::AuthorityRefusal::Mismatch {
                    field: MismatchField::Cluster,
                },
            ));
        }
        assignment.machine.join_approval = Some(approval.clone());
        assignment.machine.runtime.management_identity = None;
        let seals_trust = claims(&request, ployz_core::JOIN_TRUST_CAPABILITY);
        let sealing_key = self
            .seal_capsule(&key, &assignment.machine.public_key, &approval, &request)
            .await?;
        let registration = consumption::StoredRegistration {
            first_key: request.first_key,
            assigned_machine: assignment.machine,
            sealing_key: Some(sealing_key),
            devices: self.record().devices().collect(),
            grants: self
                .record()
                .grants()
                .iter()
                .map(|held| held.grant.clone())
                .collect(),
        };
        self.consume_join(
            fresh,
            consumption::JoinResult {
                approval,
                reply: consumption::JoinReply::Register(Box::new(registration.clone())),
                sealed_trust: seals_trust,
            },
        )
        .await?;
        Ok(registration.into())
    }

    /// The capsule for a joiner: the Sealing Key and `approval`, then this Machine's floors
    /// for a joiner that opens them, then for one that claims `join-trust.v1` the keys this
    /// Machine trusts and removed, read from its record under this same admission.
    async fn seal_capsule(
        &self,
        key: &SealingKey,
        recipient: &ployz_core::WireGuardPublicKey,
        approval: &Signed<JoinApproval>,
        request: &RegisterRequest,
    ) -> Result<ployz_core::SealedSealingKey, Error> {
        // The joiner's claim, not the row: Cloud's Register carries no runtime.
        let trust = claims(request, ployz_core::JOIN_TRUST_CAPABILITY)
            .then(|| join_trust(&self.record()))
            .transpose()?;
        let floors = self
            .floors_for(
                key,
                trust.is_some() || claims(request, ployz_core::FORGET_VERSIONS_CAPABILITY),
            )
            .await?;
        Ok(key.seal_join(recipient, approval, floors.as_ref(), trust.as_ref())?)
    }

    async fn replay_join(
        &self,
        stored: consumption::JoinReceipt,
        request: &RegisterRequest,
    ) -> Result<Registered, Error> {
        let consumption::JoinReply::Register(registration) = &stored.reply else {
            return Err(Error::JoinConsumed(request.machine_id));
        };
        let mut registration = Registered::from(registration.as_ref().clone());
        if !stored.settled {
            let body = stored.approval.open().map_err(Error::JoinRefused)?;
            join_approval::check_bootstrap(&body, self.record().assignments())?;
        }
        let Some(confirmation) = &request.join_confirmation else {
            return Ok(registration);
        };
        let key = self.confirm_registration(&stored, confirmation).await?;
        self.publish_member(&stored.approval).await?;
        let record = self.record();
        let set = ployz_core::JoinRestrictionSet {
            removed_keys: record.removed_keys().to_vec(),
            removed_members: record.removed_members().to_vec(),
            floors: self.approvals.floors_in(key.public_key()).await?,
        };
        registration.restrictions = Some(key.restrict_join(&stored.approval, confirmation, set));
        Ok(registration)
    }

    async fn confirm_registration(
        &self,
        stored: &consumption::JoinReceipt,
        confirmation: &ployz_core::authority::join::JoinConfirmation,
    ) -> Result<SealingKey, Error> {
        use ployz_decide::join_consumption::{Confirmation, confirm};
        let refused = || {
            Error::JoinRefused(ployz_core::authority::AuthorityRefusal::Mismatch {
                field: MismatchField::JoinConfirmation,
            })
        };
        let key = SealingKey::load(self.owner.data_dir())
            .map_err(Error::JoinRecord)?
            .ok_or_else(refused)?;
        match confirm(
            stored.settled,
            key.confirms_join(&stored.approval, confirmation),
        ) {
            Confirmation::Refuse => return Err(refused()),
            Confirmation::Settle => {
                let body = stored.approval.open().map_err(Error::JoinRefused)?;
                let (_, at) = self
                    .verify_registration(&stored.approval, &body.machine)
                    .await?;
                self.approvals
                    .settle_join(stored.approval.clone(), at)
                    .await?;
            }
            Confirmation::Replay => {}
        }
        Ok(key)
    }
}

impl consumption::JoinReceipt {
    fn matches_registration(
        &self,
        request: &RegisterRequest,
        network: ipnet::Ipv4Net,
    ) -> Result<bool, Error> {
        let body = self.approval.open().map_err(Error::JoinRefused)?;
        Ok(matches!(self.reply, consumption::JoinReply::Register(_))
            && body.network == network
            && request.matches_allocation(&body.machine)
            && request
                .join_approval
                .as_ref()
                .is_none_or(|approval| approval == &self.approval))
    }
}

fn require_unused(joiner: Member, reserved: impl Iterator<Item = Member>) -> Result<(), Error> {
    for peer in reserved {
        if peer.id == joiner.id {
            return Err(Error::JoinConsumed(joiner.id));
        }
        let field = if peer.subnet == joiner.subnet {
            MismatchField::UnusedSubnet
        } else if peer.public_key == joiner.public_key || peer.waypost_key == joiner.waypost_key {
            MismatchField::MachineAllocation
        } else {
            continue;
        };
        return Err(Error::JoinRefused(
            ployz_core::authority::AuthorityRefusal::Mismatch { field },
        ));
    }
    Ok(())
}

/// Refuse a joiner whose client can't follow the Cluster's declared Doors, judged on
/// this Server's retained facts. Such a client opens the Public Door, so only a
/// declaration of exactly the Public Door admits it.
fn admit_joiner(declared: &DoorsDeclared, request: &RegisterRequest) -> Result<(), Error> {
    if claims(request, ployz_core::SET_CLUSTER_DOORS_CAPABILITY) || declared.public_follows() {
        Ok(())
    } else {
        Err(Error::JoinerCannotFollowDoors {
            joiner: request.name.clone(),
        })
    }
}

/// Whether the joiner `request` registers claims `capability`.
fn claims(request: &RegisterRequest, capability: &str) -> bool {
    request
        .capabilities
        .iter()
        .any(|claimed| claimed == capability)
}

fn join_trust(record: &LocalMachineRecord) -> Result<crate::sealing_key::JoinTrust, Error> {
    Ok(crate::sealing_key::JoinTrust {
        roster_root: record.roster_root().ok_or(Error::NotParticipating)?,
        devices: record.devices().collect(),
        passkeys: record
            .passkeys()
            .iter()
            .map(|held| held.passkey.clone())
            .collect(),
        grants: record
            .grants()
            .iter()
            .map(|held| held.grant.clone())
            .collect(),
        removed_keys: record.removed_keys().to_vec(),
        removed_grants: record.removed_grants().to_vec(),
        removed_members: record.removed_members().to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{
        KeyChangeHeld, LocalMachineStore, RecordOwner,
        test_support::{ApprovingCluster, founder, member},
    };
    use consumption::{JoinReply, JoinResult, StoredRegistration};
    use ployz_core::{JoinRestrictionSet, authority::Timestamp, first_key::FirstKeyHint};

    // Catches a joiner admitted on a client that opens the Public Door where the Cluster
    // declared otherwise, or where no declaration has reached this Server yet.
    #[test]
    fn a_client_that_cannot_follow_the_doors_joins_only_a_public_only_cluster() {
        use super::super::ingress_doors::DoorsDeclared;
        use ployz_core::IngressDoors;
        let mut request = RegisterRequest {
            join_approval: None,
            join_confirmation: None,
            machine_id: ployz_core::MachineId::random(),
            assigned_subnet: Some("10.210.1.0/24".parse().unwrap()),
            initial_policy: Default::default(),
            name: ployz_core::MachineName::parse("joiner").unwrap(),
            storage: ployz_core::StorageChoice::None,
            public_key: ployz_core::WireGuardPublicKey([1; 32]),
            waypost_key: ployz_core::WaypostPublicKey([8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: Default::default(),
            capabilities: Vec::new(),
            first_key: None,
            adding_cli_approves: false,
        };
        let refused = [
            DoorsDeclared::Missing,
            DoorsDeclared::Cleared,
            DoorsDeclared::Unreadable,
            DoorsDeclared::Set(IngressDoors::closed()),
            DoorsDeclared::Set(IngressDoors::tunnel()),
            DoorsDeclared::Set(IngressDoors::both()),
        ];
        assert!(admit_joiner(&DoorsDeclared::Set(IngressDoors::public()), &request).is_ok());
        for declared in &refused {
            assert!(
                matches!(
                    admit_joiner(declared, &request),
                    Err(Error::JoinerCannotFollowDoors { .. })
                ),
                "{declared:?}"
            );
        }
        request.capabilities = vec![ployz_core::SET_CLUSTER_DOORS_CAPABILITY.to_owned()];
        for declared in &refused {
            assert!(admit_joiner(declared, &request).is_ok(), "{declared:?}");
        }
    }

    #[test]
    fn a_restarted_joiner_passes_the_original_roster_to_the_next_machine() {
        let dir = tempfile::tempdir().unwrap();
        let mut entry = founder(dir.path(), "entry");
        let mut cluster = ApprovingCluster::new(1);
        cluster.sealing_key = SealingKey::load(dir.path()).unwrap().unwrap();
        entry.approve_device(cluster.device()).unwrap();
        let root = entry.record().id();
        let network = entry.record().cluster_network();
        for hop in [1, 2] {
            cluster.admitting = entry.record().machine().unwrap().clone();
            let path = dir.path().join(format!("hop-{hop}"));
            let mut store = LocalMachineStore::open(&path).unwrap();
            let mut registration = cluster.registration(store.record());
            let mut approval = cluster.approval(store.record());
            registration.assigned_machine.subnet = format!("10.210.{hop}.0/24").parse().unwrap();
            approval.machine = (&registration.assigned_machine).into();
            let signed = Signed::sign(&approval, &cluster.signer).unwrap();
            registration.sealing_key = Some(
                cluster
                    .sealing_key
                    .seal_join(
                        &approval.sealing_recipient,
                        &signed,
                        None,
                        Some(&join_trust(entry.record()).unwrap()),
                    )
                    .unwrap(),
            );
            store
                .enroll(member(registration, Some(cluster.pin())))
                .unwrap();
            drop(store);
            let mut store = LocalMachineStore::open(&path).unwrap();
            assert_eq!(store.record().roster_root(), Some(root));
            assert_eq!(store.record().roster_network(), network);
            assert_eq!(store.record().cluster_network(), None);
            store
                .apply_join_restrictions(
                    &KeyChangeHeld::for_test(),
                    &JoinRestrictionSet {
                        removed_keys: vec![],
                        removed_members: vec![],
                        floors: Default::default(),
                    },
                )
                .unwrap();
            store.trust_members(Vec::new()).unwrap();
            store.complete_catch_up().unwrap();
            drop(store);
            entry = LocalMachineStore::open(&path).unwrap();
            assert_eq!(entry.record().roster_root(), Some(root));
            assert_eq!(entry.record().roster_network(), network);
            assert_eq!(entry.record().cluster_network(), None);
        }
    }

    #[test]
    fn fresh_join_cannot_reuse_a_reserved_identity_key_or_subnet() {
        let reserved = Member::from(&ApprovingCluster::new(1).admitting);
        let mut joiner = Member::from(&ApprovingCluster::new(2).admitting);
        joiner.waypost_key.0[0] ^= 1;
        joiner.subnet = "10.210.2.0/24".parse().unwrap();
        let admit = |candidate| require_unused(candidate, std::iter::once(reserved.clone()));
        admit(joiner.clone()).unwrap();
        for candidate in [
            Member {
                id: reserved.id,
                ..joiner.clone()
            },
            Member {
                public_key: reserved.public_key,
                ..joiner.clone()
            },
            Member {
                waypost_key: reserved.waypost_key,
                ..joiner.clone()
            },
            Member {
                subnet: reserved.subnet,
                ..joiner
            },
        ] {
            assert!(admit(candidate).is_err());
        }
    }

    #[tokio::test]
    async fn a_confirmation_cannot_settle_a_duplicate_bootstrap_issuer() {
        let dir = tempfile::tempdir().unwrap();
        let join_dir = tempfile::tempdir().unwrap();
        let joiner = LocalMachineStore::open(join_dir.path()).unwrap();
        let mut store = founder(dir.path(), "entry");
        let mut cluster = ApprovingCluster::new(1);
        cluster.admitting = store.record().machine().unwrap().clone();
        cluster.sealing_key = SealingKey::load(dir.path()).unwrap().unwrap();
        store.approve_device(cluster.device()).unwrap();
        let entry = LocalMachine::new(RecordOwner::spawn(store).unwrap());
        let mut body = cluster.approval(joiner.record());
        body.bootstrap.extend(body.bootstrap.clone());
        let approval = Signed::sign(&body, &cluster.signer).unwrap();
        assert!(matches!(
            entry
                .approve_join(ployz_core::ApproveJoinRequest {
                    approval: approval.clone()
                })
                .await,
            Err(Error::JoinRefused(_))
        ));
        // Simulate an answer persisted before preflight was enforced.
        let confirmation = cluster.sealing_key.confirm_join(&approval);
        let registration = cluster.registration_with(joiner.record(), Some(&body));
        entry
            .approvals
            .consume_join(JoinResult {
                approval,
                reply: JoinReply::Register(Box::new(StoredRegistration {
                    first_key: None,
                    assigned_machine: registration.assigned_machine,
                    sealing_key: registration.sealing_key,
                    devices: registration.devices,
                    grants: registration.grants,
                })),
                sealed_trust: true,
            })
            .await
            .unwrap();
        let receipt = entry
            .approvals
            .join_result(body.machine.id)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            entry.confirm_registration(&receipt, &confirmation).await,
            Err(Error::JoinRefused(_))
        ));
        assert!(
            entry
                .approvals
                .settled_join_approvals()
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn settlement_survives_restart_before_publication() {
        let dir = tempfile::tempdir().unwrap();
        let join_dir = tempfile::tempdir().unwrap();
        let joiner = LocalMachineStore::open(join_dir.path()).unwrap();
        let mut store = founder(dir.path(), "entry");
        let mut cluster = ApprovingCluster::new(1);
        cluster.admitting = store.record().machine().unwrap().clone();
        cluster.sealing_key = SealingKey::load(dir.path()).unwrap().unwrap();
        store.approve_device(cluster.device()).unwrap();
        let waited = ApprovingCluster::new(2);
        store.approve_device(waited.device()).unwrap();
        let entry = LocalMachine::new(RecordOwner::spawn(store).unwrap());
        let mut body = cluster.approval(joiner.record());
        let machine = body.machine.id;
        let approval = Signed::sign(&body, &cluster.signer).unwrap();
        let confirmation = cluster.sealing_key.confirm_join(&approval);
        let registration = cluster.registration_with(joiner.record(), Some(&body));
        let hint = FirstKeyHint::Device {
            code: waited.device().code(),
        };
        let answer = JoinResult {
            approval: approval.clone(),
            reply: JoinReply::Register(Box::new(StoredRegistration {
                first_key: Some(hint),
                assigned_machine: registration.assigned_machine,
                sealing_key: registration.sealing_key.clone(),
                devices: registration.devices,
                grants: registration.grants,
            })),
            sealed_trust: true,
        };
        let log = &entry.approvals;
        log.draft_join(body.clone(), Some(hint), None)
            .await
            .unwrap();
        log.consume_join(answer.clone()).await.unwrap();
        assert!(log.join_draft(machine).await.unwrap().is_some());
        assert!(log.settled_join_approvals().await.unwrap().is_empty());
        let stored = log.join_result(machine).await.unwrap().unwrap();
        body.signer = waited.device().into();
        body.devices.push(waited.device());
        let other = Signed::sign(&body, &waited.signer).unwrap();
        entry
            .require_replaceable(&stored, Some(hint), &other)
            .unwrap();
        assert!(matches!(
            entry.require_replaceable(&stored, Some(hint), &approval),
            Err(Error::JoinRefused(_))
        ));
        let substituted = FirstKeyHint::Device {
            code: ApprovingCluster::new(3).device().code(),
        };
        assert!(matches!(
            entry.require_replaceable(&stored, Some(substituted), &other),
            Err(Error::JoinConsumed(_))
        ));
        assert!(matches!(
            log.settle_join(other.clone(), body.issued_at).await,
            Err(Error::JoinConsumed(_))
        ));
        entry
            .confirm_registration(&stored, &confirmation)
            .await
            .unwrap();
        entry.owner.close().await.unwrap();

        let store = LocalMachineStore::open(dir.path()).unwrap();
        let entry = LocalMachine::new(RecordOwner::spawn(store).unwrap());
        let log = &entry.approvals;
        assert!(log.join_draft(machine).await.unwrap().is_none());
        let after = log
            .observed_now(|| Timestamp::now().plus(30 * 60_000))
            .await
            .unwrap();
        assert_eq!(
            log.unexpired_admissions(after).await.unwrap(),
            vec![body.machine.clone()]
        );
        assert_eq!(
            log.settled_join_approvals().await.unwrap(),
            vec![approval.clone()]
        );
        assert!(matches!(
            log.release_join(machine, other.clone(), body.issued_at)
                .await,
            Err(Error::JoinConsumed(_))
        ));
        assert!(matches!(
            log.consume_join(answer).await,
            Err(Error::JoinConsumed(_))
        ));
        let stored = log.join_result(machine).await.unwrap().unwrap();
        assert!(matches!(
            entry.require_replaceable(&stored, Some(hint), &other),
            Err(Error::JoinConsumed(_))
        ));
        let mut retry = RegisterRequest {
            machine_id: machine,
            name: body.machine.name,
            public_key: body.machine.public_key,
            waypost_key: body.machine.waypost_key,
            assigned_subnet: Some(body.machine.subnet),
            advertised_endpoints: body.machine.advertised_endpoints,
            public_ip: body.machine.public_ip,
            initial_policy: body.machine.policy,
            storage: ployz_core::StorageChoice::None,
            join_approval: Some(other),
            join_confirmation: Some(confirmation),
            first_key: Some(hint),
            runtime: Default::default(),
            capabilities: Vec::new(),
            adding_cli_approves: false,
        };
        assert!(!stored.matches_registration(&retry, body.network).unwrap());
        retry.join_approval = Some(approval.clone());
        retry.waypost_key.0[0] ^= 1;
        assert!(!stored.matches_registration(&retry, body.network).unwrap());
        retry.waypost_key = body.machine.waypost_key;
        assert!(stored.matches_registration(&retry, body.network).unwrap());
        let mut wrong = confirmation;
        wrong.0[0] ^= 1;
        assert!(matches!(
            entry.confirm_registration(&stored, &wrong).await,
            Err(Error::JoinRefused(_))
        ));
        entry
            .confirm_registration(&stored, &confirmation)
            .await
            .unwrap();
        assert_eq!(stored.approval, approval);
        let JoinReply::Register(replayed) = stored.reply else {
            panic!("expected registration")
        };
        assert_eq!(replayed.sealing_key, registration.sealing_key);
        entry.owner.close().await.unwrap();

        let mut store = LocalMachineStore::open(dir.path()).unwrap();
        store
            .remove_members(&[ployz_core::RemovedMember {
                id: machine,
                public_key: None,
            }])
            .unwrap();
        let entry = LocalMachine::new(RecordOwner::spawn(store).unwrap());
        assert!(
            matches!(entry.register(retry).await, Err(Error::MemberRemoved(id)) if id == machine)
        );
    }
}
