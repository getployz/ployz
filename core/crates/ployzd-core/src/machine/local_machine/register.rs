//! Register: admit a joiner, assign its subnet, and publish it to the Cluster.

use ployz_core::authority::MismatchField;
use ployz_core::{RegisterRequest, Registered};

use crate::{
    corrosion::{DeclaredDoors, ReplicatedStore},
    machine::LocalMachineRecord,
    sealing_key::SealingKey,
};

use super::{Error, LocalMachine, consumption, join_approval, published_network};

impl LocalMachine {
    /// Publish a client-selected assignment from a participating Entry Machine.
    ///
    /// The reply lists every Member but the joiner. For a joiner that claims
    /// `join.peers.v1`, a Member its approval's bootstrap names by ID, key and subnet comes
    /// without its own join approval.
    ///
    /// # Errors
    /// Rejects absent assignments, invalid assignments, unavailable storage, or
    /// a Cluster network not yet published.
    pub async fn register(&self, request: RegisterRequest) -> Result<Registered, Error> {
        let learns_peers = claims(&request, ployz_core::JOIN_PEERS_CAPABILITY);
        let mut registered = self
            .finish_members(move |local| async move {
                local.record().require_participating()?;
                if request.assigned_subnet.is_none() {
                    return Err(Error::MissingAssignment);
                }
                local.publish_assignment(request).await
            })
            .await?;
        let members = self.replicated()?.machines().await?.observations;
        registered.visible_peers = peers_of(&registered.assigned_machine, learns_peers, members);
        Ok(registered)
    }

    /// Admit a joiner, or publish the row of one already admitted. A Forget here never
    /// lands between the removal check and the row write, since both are membership work,
    /// which runs one at a time. A delete gossiped from another Member can, so the
    /// write itself refuses a row this store deleted, and a write that left no row is
    /// refused as a removal.
    async fn publish_assignment(&self, request: RegisterRequest) -> Result<Registered, Error> {
        let replicated = self.replicated()?;
        let declared = replicated
            .cluster_doors()
            .await
            .map_err(Error::DeclaredDoorsUnread)?;
        admit_joiner(&declared, &request)?;
        let publication = replicated.machine_publication().await;
        self.refuse_removed(request.machine_id, Some(request.public_key))
            .await?;
        let network = published_network(&self.record(), replicated).await?;
        let mut assignment = ployz_core::allocate_enrollment(
            &request,
            &ployz_core::EnrollmentSnapshot {
                network,
                machines: Vec::new(),
                target_versions: Default::default(),
                doors: declared.followed(),
            },
            &[],
        )?;
        let confirmed = replicated
            .machine(request.machine_id.as_str())
            .await?
            .is_some_and(|row| row.public_key == request.public_key);
        self.give_way_to_a_fresh_approval(request.machine_id, confirmed)
            .await?;
        let fresh = match self
            .enter_join(request.machine_id, |stored| {
                Ok(
                    ployz_core::authority::join::JoinAllocation::from(&assignment.machine)
                        == stored.approval.open().map_err(Error::JoinRefused)?.machine
                        && request
                            .join_approval
                            .as_ref()
                            .is_none_or(|approval| approval == &stored.approval),
                )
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
                        replicated,
                        request.first_key,
                    )
                    .await?;
                }
                return self
                    .replay_join(stored, &request, replicated, &publication)
                    .await;
            }
        };
        let members = replicated.machines().await?.observations;
        let subnet = ipnet::Ipv4Net::from(assignment.machine.subnet);
        let admitted = self
            .approvals
            .unexpired_admissions(ployz_core::authority::Timestamp::now())
            .await?;
        let unpublished = admitted
            .iter()
            .filter(|joiner| members.iter().all(|peer| peer.id != joiner.id));
        if members
            .iter()
            .map(|peer| peer.subnet)
            .chain(unpublished.map(|joiner| joiner.subnet))
            .any(|claimed| {
                let other = ipnet::Ipv4Net::from(claimed);
                subnet.contains(&other.network()) || other.contains(&subnet.network())
            })
        {
            return Err(Error::JoinRefused(
                ployz_core::authority::AuthorityRefusal::Mismatch {
                    field: MismatchField::UnusedSubnet,
                },
            ));
        }
        let approval = self
            .admit_join(&fresh, &assignment.machine, network, &request, &members)
            .await?;
        assignment.machine.join_approval = Some(approval.clone());
        assignment.machine.runtime.management_identity = None;
        let seals_trust = claims(&request, ployz_core::JOIN_TRUST_CAPABILITY);
        let (sealing_key, mesh) =
            match SealingKey::load(self.owner.data_dir()).map_err(Error::JoinRecord)? {
                Some(key) => {
                    let (capsule, endpoint) = self
                        .seal_capsule(&key, &assignment.machine.public_key, &approval, &request)
                        .await?;
                    (Some(capsule), endpoint)
                }
                None => (None, None),
            };
        let registration = consumption::StoredRegistration {
            mesh,
            assigned_machine: assignment.machine,
            target_versions: replicated.version().await?,
            sealing_key,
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
        Ok(registration.without_peers())
    }

    /// The capsule for a joiner: the Sealing Key and `approval`, then this Machine's floors
    /// for a joiner that opens them, then for one that claims `join-trust.v1` the keys this
    /// Machine trusts and removed, read from its record under this same admission.
    async fn seal_capsule(
        &self,
        key: &SealingKey,
        recipient: &ployz_core::WireGuardPublicKey,
        approval: &ployz_core::authority::Signed<ployz_core::authority::JoinApproval>,
        request: &RegisterRequest,
    ) -> Result<(ployz_core::SealedSealingKey, Option<iroh::EndpointId>), Error> {
        let trust = if claims(request, ployz_core::JOIN_TRUST_CAPABILITY) {
            let invitation = ployz_mesh_lab::catalog::Invitation::from_cluster(
                &self.owner.data_dir().join("mesh"),
            )
            .map_err(|error| Error::JoinRecord(std::io::Error::other(error)))?;
            Some(join_trust(&self.record(), invitation))
        } else {
            None
        };
        let floors = self
            .floors_for(
                key,
                trust.is_some() || claims(request, ployz_core::FORGET_VERSIONS_CAPABILITY),
            )
            .await?;
        let capsule = key.seal_join(recipient, approval, floors.as_ref(), trust.as_ref())?;
        let endpoint = trust.map(|trust| trust.mesh.endpoint());
        Ok((capsule, endpoint))
    }

    async fn replay_join(
        &self,
        stored: consumption::JoinResult,
        request: &RegisterRequest,
        replicated: &ReplicatedStore,
        publication: &crate::corrosion::MachinePublicationGuard<'_>,
    ) -> Result<Registered, Error> {
        let consumption::JoinReply::Register(registration) = &stored.reply else {
            return Err(Error::JoinConsumed(request.machine_id));
        };
        let mut registration = registration.as_ref().clone();
        let Some(confirmation) = &request.join_confirmation else {
            if stored.sealed_trust || !claims(request, ployz_core::JOIN_TRUST_CAPABILITY) {
                return Ok(registration.without_peers());
            }
            let Some(key) = SealingKey::load(self.owner.data_dir()).map_err(Error::JoinRecord)?
            else {
                return Ok(registration.without_peers());
            };
            let (capsule, endpoint) = self
                .seal_capsule(
                    &key,
                    &registration.assigned_machine.public_key,
                    &stored.approval,
                    request,
                )
                .await?;
            registration.sealing_key = Some(capsule);
            registration.mesh = endpoint;
            self.approvals
                .replace_join_result(consumption::JoinResult {
                    approval: stored.approval,
                    reply: consumption::JoinReply::Register(Box::new(registration.clone())),
                    sealed_trust: true,
                })
                .await?;
            return Ok(registration.without_peers());
        };
        let mut registration = registration.without_peers();
        let key = SealingKey::load(self.owner.data_dir()).map_err(Error::JoinRecord)?;
        let confirmed = key
            .as_ref()
            .is_some_and(|key| key.confirms_join(&stored.approval, confirmation));
        if !confirmed {
            return Err(Error::JoinRefused(
                ployz_core::authority::AuthorityRefusal::Mismatch {
                    field: MismatchField::JoinConfirmation,
                },
            ));
        }
        replicated.refresh_removed_members().await?;
        // The approval must still hold here: its window on the floored clock, its signer
        // and every key it lists. Once it lapses, a resend of a row already out changes
        // nothing and still answers.
        let machine = registration.assigned_machine.clone();
        let body = stored.approval.open().map_err(Error::JoinRefused)?;
        let verified_at = match self
            .verify_join(&stored.approval, &body.machine, body.network)
            .await
        {
            Ok((_, at)) => Some(at),
            Err(unavailable @ Error::ApprovalRecordUnavailable(_)) => return Err(unavailable),
            Err(refused) => {
                let published = replicated
                    .machine(machine.id.as_str())
                    .await?
                    .is_some_and(|row| row.public_key == machine.public_key);
                if !published {
                    return Err(refused);
                }
                None
            }
        };
        self.approvals
            .settle_join(
                machine.id,
                verified_at.unwrap_or_else(ployz_core::authority::Timestamp::now),
            )
            .await?;
        if verified_at.is_some() {
            publication.register(machine.clone()).await?;
            if replicated.machine(machine.id.as_str()).await?.is_none() {
                self.refuse_removed(machine.id, None).await?;
                return Err(Error::MemberRemoved(machine.id));
            }
        }
        if let Some(key) = key {
            let record = self.record();
            let set = ployz_core::JoinRestrictionSet {
                removed_keys: record.removed_keys().to_vec(),
                removed_members: record.removed_members().to_vec(),
                floors: self.approvals.floors_in(key.public_key()).await?,
            };
            registration.restrictions =
                Some(key.restrict_join(&stored.approval, confirmation, set));
        }
        Ok(registration)
    }
}

/// Refuse a joiner whose client can't follow the Cluster's declared Doors, judged on
/// this Machine's own replica. Such a client would open the Public Door, so only an
/// undeclared Cluster or one declared Public admits it.
fn admit_joiner(declared: &DeclaredDoors, request: &RegisterRequest) -> Result<(), Error> {
    let follows = request
        .capabilities
        .iter()
        .any(|claimed| claimed == ployz_core::SET_CLUSTER_DOORS_CAPABILITY);
    let admitted = follows
        || match declared {
            DeclaredDoors::Undeclared => true,
            DeclaredDoors::Declared(doors) => doors.is_public_only(),
            DeclaredDoors::Unreadable => false,
        };
    if admitted {
        Ok(())
    } else {
        Err(Error::JoinerCannotFollowDoors {
            joiner: request.name.clone(),
        })
    }
}

fn peers_of(
    joiner: &ployz_core::Machine,
    learns_peers: bool,
    members: Vec<ployz_core::Machine>,
) -> Vec<ployz_core::Machine> {
    let pinned: std::collections::HashSet<_> = joiner
        .join_approval
        .as_ref()
        .filter(|_| learns_peers)
        .and_then(|approval| approval.open().ok())
        .map(|body| body.bootstrap)
        .unwrap_or_default()
        .into_iter()
        .map(|peer| (peer.id, peer.public_key, peer.subnet))
        .collect();
    members
        .into_iter()
        .filter(|machine| machine.id != joiner.id)
        .map(|mut peer| {
            if pinned.contains(&(peer.id, peer.public_key, peer.subnet)) {
                peer.join_approval = None;
            }
            peer
        })
        .collect()
}

/// Whether the joiner `request` registers claims `capability`.
fn claims(request: &RegisterRequest, capability: &str) -> bool {
    request
        .capabilities
        .iter()
        .any(|claimed| claimed == capability)
}

/// The trust this Machine seals for a joiner: the keys it trusts and the ones it removed.
fn join_trust(
    record: &LocalMachineRecord,
    invitation: ployz_mesh_lab::catalog::Invitation,
) -> crate::sealing_key::JoinTrust {
    crate::sealing_key::JoinTrust {
        mesh: Box::new(invitation),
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
    }
}
