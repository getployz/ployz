//! All local and received membership changes take the same admission turn.

use super::{Error, LocalMachine};
use crate::machine::{
    LocalMachineRecord, LocalMachineStore,
    waypost::{
        Grant,
        directory::{Directory, Fact, Withdrawal, binding, invalid},
        key, owner,
        setting::Admission,
    },
};
use ployz_core::{
    MachineId, RemovedMember,
    authority::{JoinApproval, Member, Signed},
};
use ployz_decide::member_removal::{Import, import, permits_grant, releases_warning};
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
                let record = store.record();
                let withdrawal = Withdrawal::issue(record, target).map_err(Error::JoinRecord)?;
                let deny = Fact::Deny(withdrawal.clone());
                let id = deny.digest().map_err(Error::JoinRecord)?;
                let witnesses = record
                    .witnesses(&withdrawal, id)
                    .map_err(Error::JoinRecord)?;
                // The withdrawal always lands. Its witness only when it fits.
                let mut facts = vec![deny];
                if record
                    .history
                    .fits(&[facts.as_slice(), &witnesses].concat())
                    .map_err(Error::JoinRecord)?
                {
                    facts.extend(witnesses);
                }
                store.commit_facts(facts)?;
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
        facts: Vec<(Fact, Option<iroh::Signature>)>,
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
                        .review(&source, facts, mode, resolution)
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
        self.conflicts
            .iter()
            .filter_map(move |row| {
                ployz_decide::member_removal::rivals(own.as_ref()?, &Member::from(row))
                    .then_some(row.id)
            })
            .chain(self.warned_rivals())
    }

    pub(in crate::machine) fn warned_rivals(&self) -> impl Iterator<Item = MachineId> + '_ {
        self.history.facts.iter().filter_map(|fact| match fact {
            Fact::Dispute(d)
                if !self.removes_member(d.rival.id, Some(d.rival.public_key))
                    && !self
                        .conflicts
                        .iter()
                        .any(|row| Member::from(row) == d.rival) =>
            {
                Some(d.rival.id)
            }
            Fact::Join(_) | Fact::Deny(_) | Fact::Dispute(_) | Fact::Setting(_) => None,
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
        if self.removes_member(own.id, Some(own.public_key))
            || own.id == source.id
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
                && self.rivals().next().is_none()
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

    fn accepts_withdrawal(
        &self,
        source: &Member,
        report: &Withdrawal,
        mode: Import,
        resolution: Option<MachineId>,
    ) -> bool {
        if mode != Import::Complete {
            // Removing one contender can activate another.
            return !self.conflicts.iter().any(|row| {
                row.id == report.target.id
                    || Some(row.public_key) == report.target.public_key
                    || Some(row.waypost_key) == report.endpoint
            });
        }
        let Some(rival) = resolution else {
            return true;
        };
        if report.target.id == self.id() {
            return true;
        }
        if report.target.id != rival {
            return self
                .journal_active
                .iter()
                .any(|row| row.id != source.id && report.matches(&Member::from(row)));
        }
        self.history.facts.iter().all(|fact| match fact {
            Fact::Dispute(warning) if warning.rival.id == rival => {
                report.matches(&warning.rival)
                    && releases_warning(
                        &warning.author,
                        source,
                        &report.author,
                        self.removed_members(),
                    )
            }
            Fact::Join(_) | Fact::Deny(_) | Fact::Dispute(_) | Fact::Setting(_) => true,
        })
    }

    fn review(
        &self,
        source: &Member,
        facts: Vec<(Fact, Option<iroh::Signature>)>,
        mode: Import,
        resolution: Option<MachineId>,
    ) -> io::Result<Vec<Fact>> {
        if resolution.is_some() && mode != Import::Complete {
            return Ok(Vec::new());
        }
        let complete = mode == Import::Complete && resolution.is_none();
        let mut withdrawals = Vec::new();
        let mut grants = Vec::new();
        let mut settings = Vec::new();
        let pins: HashSet<Member> = self.journal_active.iter().map(Member::from).collect();
        for (item, signature) in facts {
            if self.history.index.contains_key(&item.digest()?) {
                continue;
            }
            match &item {
                Fact::Deny(report)
                    if report.verified(self)
                        && report.confirmed_by(source, signature.as_ref())
                        && self.accepts_withdrawal(source, report, mode, resolution) =>
                {
                    withdrawals.push(item);
                }
                Fact::Dispute(warning)
                    if resolution.is_none()
                        && warning.verified(self, source)
                        && !self
                            .removes_member(warning.rival.id, Some(warning.rival.public_key)) =>
                {
                    withdrawals.push(item);
                }
                Fact::Join(grant) if complete => {
                    // An old approval can outlive its signing Device. It
                    // cannot vouch for a new binding or veto a separate one.
                    if let Some((issuer, member)) = self.verify_grant(grant) {
                        grants.push((issuer, member, item));
                    }
                }
                Fact::Setting(_) if resolution.is_none() => settings.push(item),
                Fact::Join(_) | Fact::Deny(_) | Fact::Dispute(_) | Fact::Setting(_) => continue,
            }
        }
        let mut known = pins.clone();
        // Reachability is anchored in our own pins. Two grants naming one
        // another cannot introduce themselves. Only a complete offer has grants.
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
        grants.retain(|(issuer, _, _)| known.contains(issuer));
        if grants.is_empty() {
            return self.accept_settings(withdrawals, settings);
        }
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
        // A withdrawal or a dispute in this very offer can break a
        // dependency chain. Walk it again using only still-eligible issuers.
        let mut accepted = withdrawals;
        let mut proven = pins;
        grants.retain(|(issuer, member, _)| {
            permits_grant(issuer, member, &active, projected.removed_members())
        });
        loop {
            let before = grants.len();
            grants.retain(|(issuer, member, item)| {
                if !proven.contains(issuer) {
                    return true;
                }
                proven.insert(member.clone());
                accepted.push(item.clone());
                false
            });
            if grants.len() == before {
                break;
            }
        }
        self.accept_settings(accepted, settings)
    }

    /// Judge settings against the roster this batch leaves, in any delivery
    /// order. A change whose predecessor never arrives waits for a later offer.
    /// A departed author's change enters only as history of an accepted change
    /// that counts, and leaves with it when that change is not accepted.
    fn accept_settings(
        &self,
        mut accepted: Vec<Fact>,
        pending: Vec<Fact>,
    ) -> io::Result<Vec<Fact>> {
        if pending.is_empty() {
            return Ok(accepted);
        }
        let mut history = Directory::clone(&self.history);
        for item in &accepted {
            history.push(item.clone())?;
        }
        let mut projected = self.clone();
        projected
            .apply_directory(&history)
            .map_err(io::Error::other)?;
        let mut pending = pending
            .into_iter()
            .filter_map(|item| match item {
                Fact::Setting(change) => Some(change),
                Fact::Join(_) | Fact::Deny(_) | Fact::Dispute(_) => None,
            })
            .map(|change| Ok((Fact::Setting(change.clone()).digest()?, change)))
            .collect::<io::Result<Vec<_>>>()?;
        let vouched = projected.vouched(
            &history,
            pending.iter().map(|(id, change)| (id, change.as_ref())),
        );
        let (mut count, mut bytes) = history.setting_room()?;
        let mut taken = Vec::new();
        loop {
            let mut progressed = false;
            let mut waiting = Vec::new();
            for (id, change) in pending {
                match projected.admit_setting(&change, &history, vouched.contains(&id)) {
                    Admission::Wait => waiting.push((id, change)),
                    Admission::Refuse => {}
                    Admission::Accept => {
                        let item = Fact::Setting(change.clone());
                        if let Some(size) = Directory::setting_size(&item)? {
                            if count == 0 || size > bytes {
                                continue;
                            }
                            count -= 1;
                            bytes -= size;
                        }
                        history.push(item)?;
                        taken.push((id, change));
                        progressed = true;
                    }
                }
            }
            pending = waiting;
            if !progressed || pending.is_empty() {
                break;
            }
        }
        let kept = projected.vouched(
            &history,
            taken.iter().map(|(id, change)| (id, change.as_ref())),
        );
        accepted.extend(
            taken
                .into_iter()
                .filter(|(id, change)| !projected.tentative(change) || kept.contains(id))
                .map(|(_, change)| Fact::Setting(change)),
        );
        Ok(accepted)
    }
}
