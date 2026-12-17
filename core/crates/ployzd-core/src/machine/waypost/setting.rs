//! Cluster settings that must outlive the Server that wrote them. Each change is
//! one signed fact that names the changes it replaces.

use std::{collections::BTreeSet, io};

use iroh::Signature;
use ployz_core::{
    CertificateHost, ClusterName, IngressDoors, MachineId,
    authority::{
        BucketApproval, Member,
        bucket::{self, BucketFacts},
    },
};
use serde::{Deserialize, Serialize};

use super::directory::{Directory, Fact, Id, binding, invalid};
use crate::machine::LocalMachineRecord;

const MAX_SETTINGS: usize = super::directory::MAX_ITEMS / 4;
const MAX_SETTING_BYTES: usize = super::directory::MAX_BYTES / 16;

/// SHA-256 of a manual certificate's leaf in DER. Never key material.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub(crate) struct CertificateFingerprint(pub [u8; 32]);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Value {
    Name(ClusterName),
    /// `None` clears the declaration.
    Doors(Option<IngressDoors>),
    Bucket(Box<BucketApproval>),
    /// `None` hands the hostname back to ACME.
    Certificate {
        host: CertificateHost,
        fingerprint: Option<CertificateFingerprint>,
    },
    /// Whether `member` may hold certificate keys. Only that Member writes it.
    Ingress {
        member: Member,
        accepts: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Subject<'a> {
    Name,
    Doors,
    Bucket,
    Certificate(&'a CertificateHost),
    Ingress(&'a Member),
}

impl Value {
    fn subject(&self) -> Subject<'_> {
        match self {
            Self::Name(_) => Subject::Name,
            Self::Doors(_) => Subject::Doors,
            Self::Bucket(_) => Subject::Bucket,
            Self::Certificate { host, .. } => Subject::Certificate(host),
            Self::Ingress { member, .. } => Subject::Ingress(member),
        }
    }

    fn clears(&self) -> bool {
        matches!(
            self,
            Self::Doors(None)
                | Self::Certificate {
                    fingerprint: None,
                    ..
                }
                | Self::Ingress { accepts: false, .. }
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::machine) struct Setting {
    pub author: Member,
    /// One more than the highest change in `after`.
    pub generation: u64,
    /// Every change of the same subject the author held when it wrote this one.
    pub after: BTreeSet<Id>,
    pub value: Value,
    signature: Signature,
}

/// What a replica holds for one subject. Missing and cleared differ.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Declared<T> {
    Missing,
    Cleared,
    Set(T),
}

/// One hostname's manual certificate policy as this replica holds it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CertificatePolicy {
    pub state: Declared<CertificateFingerprint>,
    /// Logical revision of the resolved policy, 0 while Missing.
    pub revision: u64,
    /// Digest over the change IDs that make up the resolved policy, `None` while
    /// Missing. A clear or a set binds to exactly these changes.
    pub binding: Option<Id>,
}

#[derive(Debug, thiserror::Error, Eq, PartialEq)]
#[error("Servers hold conflicting changes to the Cluster's {0}. Set it again to settle them.")]
pub struct SettingConflict(pub &'static str);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::machine) enum Admission {
    Accept,
    /// A replaced change is not held yet.
    Wait,
    Refuse,
}

impl Setting {
    fn message(
        record: &LocalMachineRecord,
        author: &Member,
        generation: u64,
        after: &BTreeSet<Id>,
        value: &Value,
    ) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(
            "ployz.setting.v1",
            record.roster().ok_or_else(invalid)?,
            record.membership_cluster,
            author,
            generation,
            after,
            value,
        ))?)
    }

    pub(in crate::machine) fn issue(
        record: &LocalMachineRecord,
        generation: u64,
        after: BTreeSet<Id>,
        value: Value,
    ) -> io::Result<Self> {
        let author = super::owner(record).ok_or_else(invalid)?;
        let signature =
            super::key(record).sign(&Self::message(record, &author, generation, &after, &value)?);
        Ok(Self {
            author,
            generation,
            after,
            value,
            signature,
        })
    }

    fn signed(&self, record: &LocalMachineRecord) -> bool {
        binding(&self.author).is_some_and(|id| {
            Self::message(
                record,
                &self.author,
                self.generation,
                &self.after,
                &self.value,
            )
            .is_ok_and(|msg| id.verify(&msg, &self.signature).is_ok())
        })
    }
}

fn setting<'d>(history: &'d Directory, id: &Id) -> Option<&'d Setting> {
    match history.get(id)? {
        Fact::Setting(setting) => Some(setting),
        Fact::Join(_) | Fact::Deny(_) | Fact::Dispute(_) => None,
    }
}

fn settings(history: &Directory) -> impl Iterator<Item = (&Id, &Setting)> {
    history
        .index
        .keys()
        .filter_map(|id| Some((id, setting(history, id)?)))
}

fn heads<'d>(history: &'d Directory, subject: Subject<'_>) -> Vec<(&'d Id, &'d Setting)> {
    let replaced: BTreeSet<&Id> = settings(history).flat_map(|(_, s)| &s.after).collect();
    settings(history)
        .filter(|(id, s)| s.value.subject() == subject && !replaced.contains(id))
        .collect()
}

fn one<'d>(
    heads: &[(&Id, &'d Setting)],
    what: &'static str,
) -> Result<Option<&'d Value>, SettingConflict> {
    let mut values = heads.iter().map(|(_, s)| &s.value);
    let first = values.next();
    if values.any(|value| Some(value) != first) {
        return Err(SettingConflict(what));
    }
    Ok(first)
}

impl Directory {
    /// Settings may never take the room membership keeps for withdrawals.
    pub(in crate::machine) fn setting_room(&self) -> io::Result<(usize, usize)> {
        let mut count = 0;
        let mut bytes = 0;
        for (_, item) in settings(self) {
            count += 1;
            bytes += serde_json::to_vec(item)?.len();
        }
        Ok((
            MAX_SETTINGS.saturating_sub(count),
            MAX_SETTING_BYTES.saturating_sub(bytes),
        ))
    }

    pub(in crate::machine) fn setting_size(fact: &Fact) -> io::Result<usize> {
        match fact {
            Fact::Setting(item) => Ok(serde_json::to_vec(item)?.len()),
            Fact::Join(_) | Fact::Deny(_) | Fact::Dispute(_) => Err(invalid()),
        }
    }
}

impl LocalMachineRecord {
    /// Check a change against `history`, which may hold changes staged beside it.
    pub(in crate::machine) fn admit_setting(
        &self,
        item: &Setting,
        history: &Directory,
    ) -> Admission {
        if !item.signed(self) {
            return Admission::Refuse;
        }
        let active = self
            .journal_active
            .iter()
            .any(|row| Member::from(row) == item.author);
        // A departed author can still narrow. Only a held withdrawal of its
        // exact binding proves it was ever a member.
        let departed = || {
            history
                .facts
                .iter()
                .any(|f| matches!(f, Fact::Deny(d) if d.matches(&item.author)))
        };
        if !active && !(item.value.clears() && departed()) {
            return Admission::Refuse;
        }
        let mut generation = 0;
        let mut floor = 0;
        for id in &item.after {
            let Some(prior) = setting(history, id) else {
                return Admission::Wait;
            };
            if prior.value.subject() != item.value.subject() {
                return Admission::Refuse;
            }
            generation = generation.max(prior.generation);
            if let (Value::Bucket(approval), Some(cluster)) =
                (&prior.value, self.membership_cluster)
            {
                let Ok(held) = bucket::installed(approval, cluster) else {
                    return Admission::Refuse;
                };
                floor = floor.max(held.record.generation);
            }
        }
        if generation.checked_add(1) != Some(item.generation) {
            return Admission::Refuse;
        }
        let valid = match &item.value {
            Value::Doors(Some(doors)) => doors.is_known(),
            Value::Bucket(approval) => bucket::verify(
                approval,
                &BucketFacts {
                    cluster: self.membership_cluster,
                    trusted: &self.trusted_keys(),
                },
            )
            .is_ok_and(|verified| verified.record.generation > floor),
            Value::Ingress { member, .. } => *member == item.author,
            Value::Name(_) | Value::Doors(None) | Value::Certificate { .. } => true,
        };
        if valid {
            Admission::Accept
        } else {
            Admission::Refuse
        }
    }

    /// Changes to `value`'s subject that no held change replaces.
    pub(in crate::machine) fn setting_heads(&self, value: &Value) -> Vec<(Id, Setting)> {
        heads(&self.history, value.subject())
            .into_iter()
            .map(|(id, s)| (*id, s.clone()))
            .collect()
    }

    /// Active Servers that may hold certificate keys: the role this exact
    /// binding last signed for itself, else its signed join policy. A
    /// conflict or an unknown binding holds nothing. Never a live profile.
    pub(crate) fn certificate_holders(&self) -> BTreeSet<MachineId> {
        self.assignments()
            .iter()
            .filter(|row| {
                let member = Member::from(*row);
                match one(
                    &heads(&self.history, Subject::Ingress(&member)),
                    "ingress role",
                ) {
                    Ok(None) => row.accepts_ingress,
                    Ok(Some(Value::Ingress { accepts, .. })) => *accepts,
                    Ok(Some(_)) | Err(_) => false,
                }
            })
            .map(|row| row.id)
            .collect()
    }

    /// The latest logical revision wins, then the higher author ID. A display
    /// value only, never authority.
    #[must_use]
    pub fn cluster_name(&self) -> Option<ClusterName> {
        let (_, latest) =
            heads(&self.history, Subject::Name)
                .into_iter()
                .max_by(|(a_id, a), (b_id, b)| {
                    (a.generation, a.author.id.as_str(), a_id).cmp(&(
                        b.generation,
                        b.author.id.as_str(),
                        b_id,
                    ))
                })?;
        match &latest.value {
            Value::Name(name) => Some(name.clone()),
            Value::Doors(_)
            | Value::Bucket(_)
            | Value::Certificate { .. }
            | Value::Ingress { .. } => None,
        }
    }

    pub(crate) fn cluster_doors(&self) -> Result<Declared<IngressDoors>, SettingConflict> {
        Ok(match one(&heads(&self.history, Subject::Doors), "Doors")? {
            None => Declared::Missing,
            Some(Value::Doors(None)) => Declared::Cleared,
            Some(Value::Doors(Some(doors))) => Declared::Set(doors.clone()),
            Some(
                Value::Name(_)
                | Value::Bucket(_)
                | Value::Certificate { .. }
                | Value::Ingress { .. },
            ) => {
                return Err(SettingConflict("Doors"));
            }
        })
    }

    /// The original customer approval of the backup destination.
    pub(crate) fn bucket_approval(&self) -> Result<Option<BucketApproval>, SettingConflict> {
        match one(&heads(&self.history, Subject::Bucket), "backup bucket")? {
            None => Ok(None),
            Some(Value::Bucket(approval)) => Ok(Some(BucketApproval::clone(approval))),
            Some(
                Value::Name(_)
                | Value::Doors(_)
                | Value::Certificate { .. }
                | Value::Ingress { .. },
            ) => Err(SettingConflict("backup bucket")),
        }
    }

    pub(crate) fn certificate_policy(
        &self,
        host: &CertificateHost,
    ) -> Result<CertificatePolicy, SettingConflict> {
        let what = "manual certificate";
        let heads = heads(&self.history, Subject::Certificate(host));
        let state = match one(&heads, what)? {
            None => Declared::Missing,
            Some(Value::Certificate {
                fingerprint: None, ..
            }) => Declared::Cleared,
            Some(Value::Certificate {
                fingerprint: Some(fingerprint),
                ..
            }) => Declared::Set(*fingerprint),
            Some(Value::Name(_) | Value::Doors(_) | Value::Bucket(_) | Value::Ingress { .. }) => {
                return Err(SettingConflict(what));
            }
        };
        Ok(CertificatePolicy {
            state,
            revision: heads.iter().map(|(_, s)| s.generation).max().unwrap_or(0),
            binding: (!heads.is_empty())
                .then(|| Directory::inventory(heads.iter().map(|(id, _)| *id))),
        })
    }
}
