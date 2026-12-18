//! Machine-local join proposals and Device-approved admission.

use ployz_core::authority::MismatchField;
use ployz_core::{
    ADDING_CLI_APPROVAL_MILLIS, ApproveJoinRequest, ConfirmJoinRequest, DeviceKey, JoinApproved,
    JoinConfirmed, Machine, MachineId, PendingJoins, RegisterRequest, WireGuardPublicKey,
    authority::{AuthorityRefusal, JoinApproval, Purpose, Signed, SignerKey, Timestamp, join},
    first_key::FirstKeyHint,
};

use super::{Error, LocalMachine};
use crate::machine::waypost::Grant;

fn active_member(peers: &[Machine], member: join::Member) -> bool {
    peers
        .binary_search_by_key(&member.id, |peer| peer.id)
        .ok()
        .and_then(|index| peers.get(index))
        .is_some_and(|peer| join::Member::from(peer) == member)
}

pub(super) fn check_bootstrap(body: &JoinApproval, peers: &[Machine]) -> Result<(), Error> {
    let includes_entry = matches!(body.admitting_machines.as_slice(), [entry]
        if body.bootstrap.iter().any(|peer| peer.id == *entry));
    if !includes_entry
        || !body
            .bootstrap
            .iter()
            .all(|peer| active_member(peers, peer.into()))
    {
        return Err(Error::JoinRefused(AuthorityRefusal::Mismatch {
            field: MismatchField::BootstrapPeers,
        }));
    }
    Ok(())
}

/// What entering a join found for one Machine.
pub(crate) enum Entered {
    /// An earlier entry already answered this request; the answer stands.
    Replayed(Box<super::consumption::JoinReceipt>),
    /// Nothing is stored for the Machine, so this entry may admit it.
    Fresh(FreshJoin),
}

/// The fact that no answer is stored for `machine`, which only
/// [`LocalMachine::enter_join`] can state and which consuming a join takes.
pub(crate) struct FreshJoin {
    machine: MachineId,
}

impl LocalMachine {
    /// The joins waiting for a person's approval: drafted and not yet approved, or answered
    /// under a key other than the one the joiner said it waits for, which that joiner refuses.
    pub async fn pending_joins(&self, only: Option<MachineId>) -> Result<PendingJoins, Error> {
        let now = Timestamp::now();
        let mut pending = PendingJoins::default();
        for draft in self
            .approvals
            .unapproved_joins(now)
            .await?
            .into_iter()
            .filter(|draft| only.is_none_or(|machine| draft.body.machine.id == machine))
        {
            if self
                .record()
                .removes_member(draft.body.machine.id, Some(draft.body.machine.public_key))
            {
                continue;
            }
            if let Some(stored) = &draft.stored
                && !self.answered_with_another_key(stored, draft.first_key)
            {
                continue;
            }
            if active_member(self.record().assignments(), (&draft.body.machine).into()) {
                continue;
            }
            if draft.adding_cli_until.is_some_and(|until| now < until) {
                pending.cli_approving.insert(draft.body.machine.id);
            }
            if let Some(hint) = draft.first_key {
                pending.first_keys.insert(draft.body.machine.id, hint);
            }
            pending.joins.push(draft.body);
        }
        Ok(pending)
    }

    /// Whether `stored` answered a joiner that waits for `first_key` under an approval some
    /// other key signed. Such a joiner refuses the capsule, unless the person's CLI pinned
    /// that key, so a fresh approval may take its place until the joiner confirms.
    fn answered_with_another_key(
        &self,
        stored: &super::consumption::JoinReceipt,
        first_key: Option<FirstKeyHint>,
    ) -> bool {
        let super::consumption::JoinReply::Register(registration) = &stored.reply else {
            return false;
        };
        !stored.settled
            && registration.first_key == first_key
            && first_key.is_some_and(|hint| {
                join::approver(&stored.approval, &self.record().trusted_keys())
                    .is_some_and(|approver| !approver.is_hinted(&hint))
            })
    }

    pub async fn approve_join(&self, request: ApproveJoinRequest) -> Result<JoinApproved, Error> {
        self.finish_members(move |local| async move {
            let body = request.approval.open().map_err(Error::JoinRefused)?;
            local.refuse_removed(body.machine.id, body.machine.public_key)?;
            let (_, verified_at) = local
                .verify_registration(&request.approval, &body.machine)
                .await?;
            if let Some(stored) = local.approvals.join_result(body.machine.id).await? {
                let first_key = local
                    .approvals
                    .join_draft(body.machine.id)
                    .await?
                    .and_then(|draft| draft.first_key);
                local.require_replaceable(&stored, first_key, &request.approval)?;
                if active_member(local.record().assignments(), (&body.machine).into()) {
                    return Err(Error::JoinConsumed(body.machine.id));
                }
            }
            local
                .approvals
                .approve_join(body, request.approval, verified_at)
                .await?;
            Ok(JoinApproved {})
        })
        .await
    }

    /// Refuse a fresh approval for a join already answered, unless the answer was approved
    /// under a key the joiner doesn't wait for, the joiner hasn't confirmed it, and the fresh
    /// one is signed by the key it does wait for.
    pub(super) fn require_replaceable(
        &self,
        stored: &super::consumption::JoinReceipt,
        first_key: Option<FirstKeyHint>,
        fresh: &Signed<JoinApproval>,
    ) -> Result<(), Error> {
        let body = stored.approval.open().map_err(Error::JoinRefused)?;
        let replacement = fresh.open().map_err(Error::JoinRefused)?;
        if replacement.machine != body.machine || replacement.network != body.network {
            return Err(Error::JoinConsumed(body.machine.id));
        }
        let Some(hint) = first_key.filter(|_| self.answered_with_another_key(stored, first_key))
        else {
            return Err(Error::JoinConsumed(body.machine.id));
        };
        let trusted = self.record().trusted_keys();
        if join::approver(fresh, &trusted).is_none_or(|approver| !approver.is_hinted(&hint)) {
            return Err(Error::JoinRefused(AuthorityRefusal::Mismatch {
                field: MismatchField::FirstKey,
            }));
        }
        Ok(())
    }

    /// Before a joiner registers again: when a person approved its join afresh to replace
    /// an answer the joiner refused, drop that answer so the fresh approval admits it. An
    /// approval that no longer verifies here leaves the answer as it is.
    pub(super) async fn give_way_to_a_fresh_approval(
        &self,
        request: &RegisterRequest,
        machine: &Machine,
    ) -> Result<(), Error> {
        let Some(draft) = self.approvals.join_draft(machine.id).await? else {
            return Ok(());
        };
        let Some(fresh) = draft.approval else {
            return Ok(());
        };
        let Some(stored) = self.approvals.join_result(machine.id).await? else {
            return Ok(());
        };
        if stored.settled
            || request.join_confirmation.is_some()
            || request
                .join_approval
                .as_ref()
                .is_some_and(|approval| approval != &fresh)
            || request.first_key != draft.first_key
        {
            return Ok(());
        }
        let verified_at = match self.verify_registration(&fresh, &machine.into()).await {
            Ok((body, verified_at)) => {
                if check_bootstrap(&body, self.record().assignments()).is_err() {
                    return Ok(());
                }
                verified_at
            }
            Err(unavailable @ Error::ApprovalRecordUnavailable(_)) => return Err(unavailable),
            Err(_) => return Ok(()),
        };
        self.require_replaceable(&stored, draft.first_key, &fresh)?;
        self.approvals
            .release_join(machine.id, fresh, verified_at)
            .await
    }

    pub(super) fn refuse_removed(
        &self,
        machine: MachineId,
        public_key: WireGuardPublicKey,
    ) -> Result<(), Error> {
        if self.record().removes_member(machine, Some(public_key)) {
            return Err(Error::MemberRemoved(machine));
        }
        Ok(())
    }

    /// The WireGuard key a signed approval gave a joining `machine` here: from its stored
    /// answer or its approved pending join. `None` when it holds neither.
    pub(crate) async fn joining_key(
        &self,
        machine: MachineId,
    ) -> Result<Option<WireGuardPublicKey>, Error> {
        if let Some(stored) = self.approvals.join_result(machine).await? {
            return Ok(stored
                .approval
                .open()
                .ok()
                .map(|body| body.machine.public_key));
        }
        Ok(self
            .approvals
            .join_draft(machine)
            .await?
            .filter(|draft| draft.approval.is_some())
            .map(|draft| draft.body.machine.public_key))
    }

    /// Take the restrictions this joiner's admitting Machine answered its confirmation with,
    /// once their MAC shows a holder of the Cluster's Sealing Key made them for this join:
    /// raise the floors, hold each removed key and Member removed, and stop waiting, so
    /// catch-up may finish. A joiner refuses anything else, so a relay that drops or forges
    /// them only keeps it from participating.
    pub async fn confirm_join(&self, request: ConfirmJoinRequest) -> Result<JoinConfirmed, Error> {
        // The restrictions stop trusting keys, so taking them is a key change.
        self.finish_key_change(move |local, key_change| {
            Box::pin(async move {
                let record = local.record();
                let approval = record
                    .machine()
                    .and_then(|machine| machine.join_approval.clone())
                    .ok_or(Error::Store(crate::machine::StoreError::NotJoining))?;
                let key = crate::sealing_key::SealingKey::load(local.owner.data_dir())
                    .map_err(Error::JoinRecord)?
                    .ok_or(Error::JoinRefused(AuthorityRefusal::NoClusterIdentity))?;
                let confirmation = key.confirm_join(&approval);
                if !key.restricts_join(&approval, &confirmation, &request.restrictions) {
                    return Err(Error::JoinRefused(AuthorityRefusal::Mismatch {
                        field: MismatchField::JoinRestrictions,
                    }));
                }
                let set = request.restrictions.set;
                local
                    .approvals
                    .install_floors(key.public_key(), set.floors.clone())
                    .await?;
                key_change
                    .mutate(&local.owner, move |store, key_change| {
                        store.apply_join_restrictions(key_change, &set)
                    })
                    .await??;
                Ok(JoinConfirmed {})
            })
        })
        .await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn require_unused_join(&self, machine: MachineId) -> Result<(), Error> {
        self.approvals.require_unused_join(machine).await
    }

    /// Where a join stands for `machine` as this Machine is asked to admit it: already
    /// answered, or untouched. A stored answer is replayed only when `same_entry` says the
    /// request repeats the one it answered; any other request for that Machine is
    /// [`Error::JoinConsumed`].
    pub(crate) async fn enter_join(
        &self,
        machine: MachineId,
        same_entry: impl FnOnce(&super::consumption::JoinReceipt) -> Result<bool, Error>,
    ) -> Result<Entered, Error> {
        let Some(stored) = self.approvals.join_result(machine).await? else {
            return Ok(Entered::Fresh(FreshJoin { machine }));
        };
        if same_entry(&stored)? {
            Ok(Entered::Replayed(Box::new(stored)))
        } else {
            Err(Error::JoinConsumed(machine))
        }
    }

    /// Record the answer to a join [`enter_join`](Self::enter_join) found untouched, so no
    /// join is consumed without having been entered.
    pub(crate) async fn consume_join(
        &self,
        fresh: FreshJoin,
        result: super::consumption::JoinResult,
    ) -> Result<(), Error> {
        let machine = result
            .approval
            .open()
            .map_err(Error::JoinRefused)?
            .machine
            .id;
        if machine != fresh.machine {
            return Err(Error::JoinRefused(AuthorityRefusal::Mismatch {
                field: MismatchField::JoiningMachine,
            }));
        }
        self.approvals.consume_join(result).await
    }

    pub(crate) async fn verify_join(
        &self,
        approval: &Signed<JoinApproval>,
        machine: &join::JoinAllocation,
        network: ipnet::Ipv4Net,
    ) -> Result<(JoinApproval, Timestamp), Error> {
        let record = self.record();
        let cluster = crate::sealing_key::SealingKey::load(self.owner.data_dir())
            .map_err(Error::JoinRecord)?
            .map(|key| key.public_key())
            .ok_or(Error::JoinRefused(AuthorityRefusal::NoClusterIdentity))?;
        let (approval, machine) = (approval.clone(), machine.clone());
        self.approvals
            .pass_or_keep_refusal(move |now| {
                join::verify(
                    &approval,
                    cluster,
                    record.id(),
                    &record.trusted_keys(),
                    &machine,
                    network,
                    now,
                )
            })
            .await?
            .map_err(Error::JoinRefused)
    }

    pub(super) async fn verify_registration(
        &self,
        approval: &Signed<JoinApproval>,
        machine: &join::JoinAllocation,
    ) -> Result<(JoinApproval, Timestamp), Error> {
        let record = self.record();
        let network = record
            .roster_network()
            .ok_or(Error::ClusterNetworkPending)?;
        let verified = self.verify_join(approval, machine, network).await?;
        Grant::preflight(
            record.roster_root().ok_or(Error::NotParticipating)?,
            approval,
            record.waypost_key(),
        )
        .map_err(Error::JoinRefused)?;
        Ok(verified)
    }

    pub(crate) async fn admit_join(
        &self,
        fresh: &FreshJoin,
        machine: &Machine,
        network: ipnet::Ipv4Net,
        request: &RegisterRequest,
    ) -> Result<Signed<JoinApproval>, Error> {
        debug_assert_eq!(
            fresh.machine, machine.id,
            "a join is admitted as it was entered"
        );
        let approval = match request.join_approval.clone() {
            Some(approval) => Some(approval),
            None => self
                .approvals
                .join_draft(machine.id)
                .await?
                .and_then(|draft| draft.approval),
        };
        if let Some(approval) = approval {
            let body = self
                .verify_registration(&approval, &join::JoinAllocation::from(machine))
                .await?
                .0;
            check_bootstrap(&body, self.record().assignments())?;
            return Ok(approval);
        }
        let adding_cli_until = request
            .adding_cli_approves
            .then(|| Timestamp::now().plus(ADDING_CLI_APPROVAL_MILLIS));
        self.draft_join(machine, network, request.first_key, adding_cli_until)
            .await?;
        Err(Error::JoinRefused(AuthorityRefusal::Unsigned {
            purpose: Purpose::Join,
        }))
    }

    /// Offer `machine`'s join for a person's approval again when its answer was approved
    /// under a key other than the one it waits for, the joiner hasn't confirmed, and no draft
    /// waits for a signature: its window closed, the answer predates kept drafts, or the
    /// approval that would replace the answer no longer verifies. The fresh draft gets a new
    /// window and the key the joiner named; the old answer stands until an approval under
    /// that key replaces it.
    pub(crate) async fn redraft_refused_join(
        &self,
        stored: &super::consumption::JoinReceipt,
        machine: &Machine,
        network: ipnet::Ipv4Net,
        first_key: Option<FirstKeyHint>,
    ) -> Result<(), Error> {
        if !self.answered_with_another_key(stored, first_key) {
            return Ok(());
        }
        let now = Timestamp::now();
        if self
            .approvals
            .join_draft(machine.id)
            .await?
            .is_some_and(|draft| draft.approval.is_none() && draft.body.expires_at >= now)
        {
            return Ok(());
        }
        self.draft_join(machine, network, first_key, None).await
    }

    /// Save a draft of `machine`'s join, with a fresh window and the trust this Machine
    /// holds now, for a person to sign.
    async fn draft_join(
        &self,
        machine: &Machine,
        network: ipnet::Ipv4Net,
        first_key: Option<FirstKeyHint>,
        adding_cli_until: Option<Timestamp>,
    ) -> Result<(), Error> {
        let record = self.record();
        let cluster = crate::sealing_key::SealingKey::load(self.owner.data_dir())
            .map_err(Error::JoinRecord)?
            .map(|key| key.public_key())
            .ok_or(Error::JoinRefused(AuthorityRefusal::NoClusterIdentity))?;
        let bootstrap = record.assignments().iter().map(Into::into).collect();
        let issued_at = Timestamp::now();
        let body = JoinApproval {
            cluster,
            machine: machine.into(),
            network,
            sealing_recipient: machine.public_key,
            devices: record.devices().collect(),
            passkeys: record
                .passkeys()
                .iter()
                .map(|trusted| trusted.passkey.clone())
                .collect(),
            grants: record
                .grants()
                .iter()
                .map(|held| held.grant.clone())
                .collect(),
            admitting_machines: vec![record.id()],
            bootstrap,
            issued_at,
            expires_at: issued_at.plus(ployz_core::authority::validity::MAX_LIFETIME_MILLIS),
            signer: SignerKey::Device(DeviceKey::from_bytes([0; 32])),
            proposal: None,
        };
        Grant::check_draft(&body).map_err(Error::JoinRefused)?;
        self.approvals
            .draft_join(body, first_key, adding_cli_until)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{LocalMachineStore, test_support::ApprovingCluster};

    #[test]
    fn bootstrap_requires_the_entry_and_only_active_bindings() {
        let cluster = ApprovingCluster::new(1);
        let dir = tempfile::tempdir().unwrap();
        let joiner = LocalMachineStore::open(dir.path()).unwrap();
        let mut body = cluster.approval(joiner.record());
        let mut peer = ApprovingCluster::new(2).admitting;
        peer.waypost_key.0[0] ^= 1;
        peer.subnet = "10.210.2.0/24".parse().unwrap();
        let mut active = [cluster.admitting.clone(), peer.clone()];
        active.sort_by_key(|machine| machine.id);
        check_bootstrap(&body, &active).unwrap();
        body.bootstrap.push((&peer).into());
        check_bootstrap(&body, &active).unwrap();
        let refused = |body: &JoinApproval, peers: &[Machine]| {
            assert!(matches!(
                check_bootstrap(body, peers),
                Err(Error::JoinRefused(AuthorityRefusal::Mismatch {
                    field: MismatchField::BootstrapPeers
                }))
            ));
        };
        refused(&body, &[cluster.admitting]);
        body.bootstrap.get_mut(1).unwrap().waypost_key.0[0] ^= 1;
        refused(&body, &active);
        body.bootstrap = vec![(&peer).into()];
        refused(&body, &active);
    }
}
