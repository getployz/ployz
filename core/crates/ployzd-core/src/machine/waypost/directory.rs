//! Local history is append-only. A durable Machine record pins an exact prefix.
//! After a crash only a longer history signed by this installation can extend it.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::Arc,
};

use super::{Grant, key};
use crate::machine::{LocalMachineBody, LocalMachineRecord, StoreError};
use iroh::{EndpointId, Signature};
use ployz_core::{
    Machine, RemovedMember, WaypostPublicKey,
    authority::{Member, join::JoinAllocation},
};
use ployz_decide::member_removal::{Standing, standings};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(in crate::machine) const FILE: &str = "members.json";
pub(in crate::machine) const MAX_ITEMS: usize = 4096;
pub(in crate::machine) const MAX_BYTES: usize = 32 << 20;
pub(in crate::machine) const MAX_ITEM: usize = 64 * 1024 + 128;
pub(in crate::machine) type Id = [u8; 32];

pub(in crate::machine) fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the signed membership history does not match this Server",
    )
}

pub(in crate::machine) fn binding(member: &Member) -> Option<EndpointId> {
    let id = EndpointId::from_bytes(&member.waypost_key.0).ok()?;
    (!id.as_verifying_key().is_weak() && member.public_key.0 != [0; 32]).then_some(id)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::machine) struct Withdrawal {
    pub author: Member,
    pub target: RemovedMember,
    pub endpoint: Option<WaypostPublicKey>,
    pub signature: Signature,
}

impl Withdrawal {
    fn message(
        record: &LocalMachineRecord,
        author: &Member,
        target: RemovedMember,
        endpoint: Option<WaypostPublicKey>,
    ) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "ployz.withdraw.v1",
            record.roster().ok_or_else(invalid)?,
            record.membership_cluster,
            author,
            target,
            endpoint,
        ))?)
    }

    pub(in crate::machine) fn issue(
        record: &LocalMachineRecord,
        target: RemovedMember,
    ) -> io::Result<Box<Self>> {
        let author = super::owner(record)
            .filter(|own| own.id != target.id && !record.assignments().is_empty())
            .ok_or_else(invalid)?;
        let endpoint = record
            .assignments()
            .iter()
            .chain(record.conflicts())
            .find(|row| row.id == target.id)
            .map(|row| row.waypost_key);
        let signature = key(record).sign(&Self::message(record, &author, target, endpoint)?);
        Ok(Box::new(Self {
            author,
            target,
            endpoint,
            signature,
        }))
    }

    pub(in crate::machine) fn matches(&self, member: &Member) -> bool {
        self.target.id == member.id
            && self.target.public_key == Some(member.public_key)
            && self.endpoint == Some(member.waypost_key)
    }

    pub(in crate::machine) fn reaffirmation(&self, source: &Member) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "ployz.withdraw.reaffirm.v1",
            source,
            self,
        ))?)
    }

    pub(in crate::machine) fn confirmed_by(
        &self,
        source: &Member,
        signature: Option<&Signature>,
    ) -> bool {
        &self.author == source
            || signature.is_some_and(|signature| {
                binding(source).is_some_and(|id| {
                    self.reaffirmation(source)
                        .is_ok_and(|msg| id.verify(&msg, signature).is_ok())
                })
            })
    }

    pub(in crate::machine) fn verified(&self, record: &LocalMachineRecord) -> bool {
        self.target.id != self.author.id
            && binding(&self.author).is_some_and(|id| {
                Self::message(record, &self.author, self.target, self.endpoint)
                    .is_ok_and(|msg| id.verify(&msg, &self.signature).is_ok())
            })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::machine) struct Dispute {
    pub author: Member,
    pub subject: Member,
    pub rival: Member,
    signature: Signature,
}

impl Dispute {
    fn message(
        record: &LocalMachineRecord,
        author: &Member,
        subject: &Member,
        rival: &Member,
    ) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "ployz.members.dispute.v1",
            record.roster().ok_or_else(invalid)?,
            record.membership_cluster,
            author,
            subject,
            rival,
        ))?)
    }

    pub(super) fn issue(
        record: &LocalMachineRecord,
        subject: Member,
        rival: Member,
    ) -> io::Result<Self> {
        let author = super::owner(record).ok_or_else(invalid)?;
        let signature = key(record).sign(&Self::message(record, &author, &subject, &rival)?);
        Ok(Self {
            author,
            subject,
            rival,
            signature,
        })
    }

    pub(in crate::machine) fn verified(
        &self,
        record: &LocalMachineRecord,
        source: &Member,
    ) -> bool {
        &self.author == source
            && super::owner(record).as_ref() == Some(&self.subject)
            && ployz_decide::member_removal::rivals(&self.subject, &self.rival)
            && binding(source).is_some_and(|id| {
                Self::message(record, source, &self.subject, &self.rival)
                    .is_ok_and(|msg| id.verify(&msg, &self.signature).is_ok())
            })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::machine) enum Fact {
    Join(Box<Grant>),
    Deny(Box<Withdrawal>),
    Dispute(Box<Dispute>),
    Setting(Box<super::setting::Setting>),
}

impl Fact {
    pub(in crate::machine) fn digest(&self) -> io::Result<Id> {
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_ITEM {
            return Err(invalid());
        }
        Ok(Sha256::digest(&bytes).into())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(in crate::machine) struct Checkpoint {
    count: usize,
    digest: Id,
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(in crate::machine) struct Directory {
    pub facts: Vec<Fact>,
    pub index: BTreeMap<Id, usize>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Image {
    facts: Vec<Fact>,
    signature: Signature,
}

impl Directory {
    pub(in crate::machine) fn push(&mut self, fact: Fact) -> io::Result<()> {
        let id = fact.digest()?;
        if self.index.contains_key(&id) {
            return Ok(());
        }
        if self.facts.len() >= MAX_ITEMS {
            return Err(invalid());
        }
        self.index.insert(id, self.facts.len());
        self.facts.push(fact);
        Ok(())
    }

    pub(in crate::machine) fn revision(&self) -> u64 {
        self.facts.len() as u64
    }

    pub(in crate::machine) fn digest(&self) -> Id {
        Self::inventory(self.public().map(|(id, _)| id))
    }

    pub(super) fn get(&self, id: &Id) -> Option<&Fact> {
        self.facts.get(*self.index.get(id)?)
    }

    pub(super) fn public(&self) -> impl Iterator<Item = (&Id, &Fact)> {
        self.index.iter().filter_map(|(id, i)| {
            let item = self.facts.get(*i).expect("index created at append");
            (!matches!(item, Fact::Dispute(_))).then_some((id, item))
        })
    }

    pub(super) fn inventory<'a>(ids: impl Iterator<Item = &'a Id>) -> Id {
        let mut digest = Sha256::new();
        for id in ids {
            digest.update(id);
        }
        digest.finalize().into()
    }

    fn prefix(&self, count: usize) -> io::Result<Checkpoint> {
        let mut digest = Sha256::new();
        for item in self.facts.get(..count).ok_or_else(invalid)? {
            digest.update(item.digest()?);
        }
        Ok(Checkpoint {
            count,
            digest: digest.finalize().into(),
        })
    }

    fn seal(&self, record: &LocalMachineRecord) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "ployz.members.v1",
            record.roster().ok_or_else(invalid)?,
            Member::from(record.cluster_machine().ok_or_else(invalid)?),
            self.prefix(self.facts.len())?,
        ))?)
    }

    pub(in crate::machine) fn write(
        &self,
        data: &Path,
        record: &LocalMachineRecord,
    ) -> io::Result<()> {
        let signature = key(record).sign(&self.seal(record)?);
        let bytes = serde_json::to_vec(&Image {
            facts: self.facts.clone(),
            signature,
        })?;
        if bytes.len() > MAX_BYTES {
            return Err(invalid());
        }
        crate::filesystem::atomic_write(&data.join(FILE), &bytes, 0o600)
    }

    /// Whether `extra` still fits this history's item and byte limits.
    pub(in crate::machine) fn fits(&self, extra: &[Fact]) -> io::Result<bool> {
        let mut bytes = serde_json::to_vec(&self.facts)?.len() + 1024;
        for fact in extra {
            bytes += serde_json::to_vec(fact)?.len() + 1;
        }
        Ok(self.facts.len() + extra.len() <= MAX_ITEMS && bytes <= MAX_BYTES)
    }

    pub(in crate::machine) fn reserve_join(&self, pending: usize) -> io::Result<()> {
        // Leave capacity to withdraw every accepted or pending assignment,
        // even at the largest allowed approval size.
        if self.facts.len().saturating_add(pending).saturating_add(1) > MAX_ITEMS / 2
            || serde_json::to_vec(&self.facts)?
                .len()
                .saturating_add((pending + 1).saturating_mul(MAX_ITEM + 1))
                > MAX_BYTES - MAX_ITEMS * 2048
        {
            return Err(io::Error::other("membership history is full"));
        }
        Ok(())
    }
}
pub(in crate::machine) fn allocated(allocation: JoinAllocation) -> Machine {
    Machine {
        join_approval: None,
        id: allocation.id,
        name: allocation.name,
        subnet: allocation.subnet,
        public_key: allocation.public_key,
        waypost_key: allocation.waypost_key,
        public_ip: allocation.public_ip,
        advertised_endpoints: allocation.advertised_endpoints,
        labels: allocation.policy.labels,
        accepts_builds: allocation.policy.accepts_builds,
        accepts_services: allocation.policy.accepts_services,
        accepts_ingress: allocation.policy.accepts_ingress,
        runtime: Default::default(),
        build_concurrency: None,
    }
}

impl LocalMachineRecord {
    pub(in crate::machine) fn read_directory(&self, data: &Path) -> io::Result<Option<Directory>> {
        if !self.has_cluster_identity() {
            return Ok(None);
        }
        let checkpoint = self.directory_checkpoint.ok_or_else(invalid)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(data.join(FILE))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_BYTES as u64 {
            return Err(invalid());
        }
        let image: Image = serde_json::from_reader(file.take(MAX_BYTES as u64 + 1))?;
        let mut directory = Directory::default();
        for fact in image.facts {
            let count = directory.facts.len();
            directory.push(fact)?;
            if directory.facts.len() == count {
                return Err(invalid());
            }
        }
        if directory.prefix(checkpoint.count)? != checkpoint {
            return Err(invalid());
        }
        key(self)
            .public()
            .verify(&directory.seal(self)?, &image.signature)
            .map_err(|_| invalid())?;
        Ok(Some(directory))
    }

    pub(in crate::machine) fn start_directory(&mut self, data: &Path) -> Result<(), StoreError> {
        let directory = Directory::default();
        self.apply_directory(&directory)?;
        if data.join(FILE).try_exists()? {
            // A previous install may have crashed after writing the empty file.
            if self.read_directory(data)?.as_ref() != Some(&directory) {
                return Err(invalid().into());
            }
        } else {
            directory.write(data, self)?;
        }
        Ok(())
    }

    pub(in crate::machine) fn anchors(&self) -> io::Result<Vec<Machine>> {
        let own = self.cluster_machine().ok_or_else(invalid)?;
        if self.cluster_network().is_some() {
            return Ok(vec![own.clone()]);
        }
        let approval = own
            .join_approval
            .as_ref()
            .ok_or_else(invalid)?
            .open()
            .map_err(|_| invalid())?;
        if approval.bootstrap.is_empty() {
            return Err(invalid());
        }
        Ok(approval.bootstrap.into_iter().map(allocated).collect())
    }

    pub(in crate::machine) fn apply_directory(
        &mut self,
        directory: &Directory,
    ) -> Result<(), StoreError> {
        if let Some(checkpoint) = self.directory_checkpoint
            && directory.prefix(checkpoint.count)? != checkpoint
        {
            return Err(invalid().into());
        }
        let mut bindings = BTreeMap::new();
        let mut withdrawn = Vec::new();
        let mut endpoints = BTreeSet::new();
        let mut disputes = Vec::new();
        let mut add = |row: Machine| {
            bindings.insert(
                (row.id, row.public_key.0, row.waypost_key.0, row.subnet),
                row,
            );
        };
        for row in self.anchors()? {
            add(row);
        }
        for item in &directory.facts {
            match item {
                Fact::Join(grant) => {
                    let body = grant.approval.open().map_err(|_| invalid())?;
                    let mut row = allocated(body.machine);
                    row.join_approval = Some(grant.approval.clone());
                    add(row);
                }
                Fact::Dispute(warning) => disputes.push(warning),
                Fact::Setting(_) => {}
                Fact::Deny(report) => {
                    withdrawn.push(report.target);
                    if let Some(pin) = report.endpoint {
                        endpoints.insert(pin.0);
                    }
                }
            }
        }
        let members: Vec<_> = bindings.values().map(Member::from).collect();
        self.had_peers = members.iter().any(|m| m.id != self.id());
        withdrawn.extend(
            members
                .iter()
                .filter(|m| endpoints.contains(&m.waypost_key.0))
                .map(|m| RemovedMember {
                    id: m.id,
                    public_key: Some(m.public_key),
                }),
        );
        ployz_decide::member_removal::merge(
            &mut self.removed_members,
            &mut members.clone(),
            &withdrawn,
        );
        self.journal_active.clear();
        self.conflicts.clear();
        let held = disputes
            .iter()
            .any(|d| !self.removes_member(d.rival.id, Some(d.rival.public_key)));
        let status = standings(&members, self.removed_members());
        for (row, standing) in bindings.into_values().zip(status) {
            match standing {
                Standing::Active if held && row.id == self.id() => self.conflicts.push(row),
                Standing::Active => self.journal_active.push(row),
                Standing::Disputed => self.conflicts.push(row),
                Standing::Removed => {}
            }
        }
        self.directory_checkpoint = Some(directory.prefix(directory.facts.len())?);
        self.history = Arc::new(directory.clone());
        let role = self.certificate_holders().contains(&self.id());
        if let LocalMachineBody::Participating { machine, .. } = &mut self.body {
            machine.accepts_ingress = role;
        }
        Ok(())
    }
}
