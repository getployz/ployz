//! All local and received membership changes take the same admission turn.

use super::{Error, LocalMachine};
use crate::machine::{
    LocalMachineRecord, LocalMachineStore,
    waypost::{
        Grant,
        directory::{Directory, Fact, Withdrawal, binding, invalid},
        key, owner,
    },
};
use ployz_core::{
    MachineId, RemovedMember,
    authority::{JoinApproval, Member, Signed},
};
use ployz_decide::member_removal::{Import, import, permits_grant};
use std::{collections::HashSet, io};

fn witness(record: &LocalMachineRecord, approval: Signed<JoinApproval>) -> Result<Fact, Error> {
    let grant = Grant::witness(
        record.roster_root().ok_or(Error::NotParticipating)?,
        approval,
        &key(record),
    )
    .ok_or(Error::DirectoryUnavailable)?;
    Ok(Fact::Join(Box::new(grant)))
}

impl LocalMachine {
    pub(super) async fn refresh_directory(&self) -> Result<(), Error> {
        self.owner
            .mutate(|store| {
                let record = store.record();
                let directory = record
                    .read_directory(store.data_dir())?
                    .ok_or_else(invalid)?;
                if directory != *record.history {
                    store.replace_directory(&directory)?;
                }
                Ok::<_, crate::machine::StoreError>(())
            })
            .await??;
        Ok(())
    }

    pub(super) async fn withdraw(&self, target: RemovedMember) -> Result<(), Error> {
        self.owner
            .mutate(move |store| {
                let withdrawal =
                    Withdrawal::issue(store.record(), target).map_err(Error::JoinRecord)?;
                store.commit_facts(vec![Fact::Deny(withdrawal)])?;
                Ok::<_, Error>(())
            })
            .await?
    }

    pub(super) async fn publish_member(
        &self,
        approval: &Signed<JoinApproval>,
    ) -> Result<(), Error> {
        let body = approval.open().map_err(Error::JoinRefused)?;
        self.refuse_removed(body.machine.id, body.machine.public_key)?;
        let item = witness(&self.record(), approval.clone())?;
        self.owner
            .mutate(move |store| store.commit_facts(vec![item]))
            .await??;
        if !self
            .record()
            .assignments()
            .iter()
            .any(|row| Member::from(row) == Member::from(&body.machine))
        {
            return Err(Error::DirectoryUnavailable);
        }
        Ok(())
    }

    /// The one-use log can commit just before a crash. Only a settled local
    /// receipt can recreate its witness. An offered approval is insufficient.
    pub(in crate::machine) async fn resume_membership(&self) -> Result<(), Error> {
        self.finish_members(|local| async move {
            local.refresh_directory().await?;
            let record = local.record();
            if record.require_participating().is_ok() {
                let mut missing = Vec::new();
                for approval in local.approvals.settled_join_approvals().await? {
                    let body = approval.open().map_err(Error::JoinRefused)?;
                    if record.removes_member(body.machine.id, Some(body.machine.public_key)) {
                        continue;
                    }
                    let item = witness(&record, approval)?;
                    if !record
                        .history
                        .index
                        .contains_key(&item.digest().map_err(Error::JoinRecord)?)
                    {
                        missing.push(item);
                    }
                }
                if !missing.is_empty() {
                    local
                        .owner
                        .mutate(move |store| store.commit_facts(missing))
                        .await??;
                }
            }
            if local.record().join_assignment_ready() {
                local
                    .owner
                    .mutate(LocalMachineStore::complete_catch_up)
                    .await??;
            }
            Ok(())
        })
        .await
    }

    pub(in crate::machine) async fn receive_facts(
        &self,
        source: Member,
        revision: u64,
        resolution: Option<MachineId>,
        facts: Vec<Fact>,
        complete: bool,
    ) -> Result<(), Error> {
        self.finish_members(move |local| async move {
            local
                .owner
                .mutate(move |store| {
                    let record = store.record();
                    let mode = import(
                        revision,
                        record.history.revision(),
                        record.contact(&source, resolution),
                        complete,
                    );
                    if mode == Import::Refuse {
                        return Err(Error::DirectoryUnavailable);
                    }
                    let accepted = record
                        .review(facts, mode, resolution)
                        .map_err(Error::JoinRecord)?;
                    if !accepted.is_empty() {
                        store.commit_facts(accepted)?;
                    }
                    if store.record().join_assignment_ready() {
                        store.complete_catch_up()?;
                    }
                    Ok::<_, Error>(())
                })
                .await?
        })
        .await
    }
}

impl LocalMachineRecord {
    pub(in crate::machine) fn rivals(&self) -> impl Iterator<Item = MachineId> + '_ {
        let own = owner(self);
        self.conflicts().filter_map(move |row| {
            let own = own.as_ref()?;
            (row.id != own.id
                && (row.subnet == own.subnet
                    || row.public_key == own.public_key
                    || row.waypost_key == own.waypost_key))
                .then_some(row.id)
        })
    }

    pub(in crate::machine) fn contact(
        &self,
        source: &Member,
        resolution: Option<MachineId>,
    ) -> bool {
        let Some(own) = owner(self) else {
            return false;
        };
        if own.id == source.id
            || !self
                .journal_active
                .iter()
                .any(|row| Member::from(row) == *source)
        {
            return false;
        }
        if let Some(target) = resolution {
            return self.assignments().is_empty() && self.rivals().any(|r| r == target);
        }
        !self.assignments().is_empty()
            || (self.phase() == ployz_core::LocalMachinePhase::Joining
                && !self.conflicts.iter().any(|row| row.id == own.id)
                && self
                    .anchors()
                    .is_ok_and(|contacts| contacts.iter().any(|row| Member::from(row) == *source)))
    }

    fn verify_grant(&self, grant: &Grant) -> Option<(Member, Member)> {
        let body = grant.approval.open().ok()?;
        let [issuer] = body.admitting_machines.as_slice() else {
            return None;
        };
        let issuer = Member::from(body.bootstrap.iter().find(|peer| peer.id == *issuer)?);
        let allocation = grant.verify(
            self.roster_root()?,
            &issuer,
            &self.trusted_keys(),
            self.membership_cluster?,
            self.roster_network()?,
        )?;
        let candidate = Member::from(&allocation);
        binding(&candidate)?;
        if candidate.id == self.id() {
            let own = self.cluster_machine()?;
            if candidate != Member::from(own) || own.join_approval.as_ref() != Some(&grant.approval)
            {
                return None;
            }
        }
        Some((issuer, candidate))
    }

    fn review(
        &self,
        facts: Vec<Fact>,
        mode: Import,
        resolution: Option<MachineId>,
    ) -> io::Result<Vec<Fact>> {
        let mut complete = mode == Import::Complete && resolution.is_none();
        let mut withdrawals = Vec::new();
        let mut grants = Vec::new();
        let mut known: HashSet<Member> = self.journal_active.iter().map(Member::from).collect();
        for item in facts {
            if self.history.index.contains_key(&item.digest()?) {
                continue;
            }
            match &item {
                Fact::Deny(report)
                    if report.verified(self)
                        && resolution.is_none_or(|id| id == report.target.id) =>
                {
                    withdrawals.push(item);
                }
                Fact::Join(grant) if complete => {
                    let Some((issuer, member)) = self.verify_grant(grant) else {
                        complete = false;
                        continue;
                    };
                    grants.push((issuer, member, item));
                }
                _ => complete = false,
            }
        }
        let direct: Vec<_> = withdrawals
            .iter()
            .filter(|item| matches!(item,Fact::Deny(r) if known.contains(&r.author)))
            .cloned()
            .collect();
        if !complete {
            return Ok(direct);
        }
        // A chain must end at one of our current pins. A cycle cannot introduce itself.
        loop {
            let before = known.len();
            for (issuer, member, _) in &grants {
                if known.contains(issuer)
                    && !self.removes_member(member.id, Some(member.public_key))
                {
                    known.insert(member.clone());
                }
            }
            if known.len() == before {
                break;
            }
        }
        if withdrawals.iter().any(|item|matches!(item,Fact::Deny(r) if !known.contains(&r.author) && !self.removes_member(r.author.id,None))) {
            return Ok(direct);
        }
        withdrawals.retain(|item| matches!(item,Fact::Deny(r) if known.contains(&r.author)));
        // Project the whole batch before trusting an issuer introduced by it.
        // A revoked issuer cannot supply another positive decision.
        let mut projected = self.clone();
        let mut history = Directory::clone(&self.history);
        for item in withdrawals
            .iter()
            .chain(grants.iter().map(|(_, _, item)| item))
        {
            history.push(item.clone())?;
        }
        projected
            .apply_directory(&history)
            .map_err(io::Error::other)?;
        let active: Vec<_> = projected.journal_active.iter().map(Member::from).collect();
        let mut accepted = withdrawals;
        for (issuer, member, fact) in grants {
            if projected.removes_member(member.id, Some(member.public_key)) {
                continue;
            }
            if !known.contains(&issuer)
                || !permits_grant(&issuer, &member, &active, projected.removed_members())
            {
                return Ok(direct);
            }
            accepted.push(fact);
        }
        Ok(accepted)
    }
}
