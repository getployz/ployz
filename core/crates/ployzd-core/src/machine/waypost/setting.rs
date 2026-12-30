//! Cluster settings that must outlive the Server that wrote them. Each change is
//! one signed fact that names the changes it replaces.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

use iroh::Signature;
use ployz_core::{
    CertificateHost, ClusterName, IngressDoors, MachineId, RegistryLoginChange,
    RequestedServiceSpec, RuleId, SealedLogin, SealingPublicKey, ServiceName,
    authority::{
        AutoDeployRule, BackupApproval, BucketApproval, BucketPlace, Member, ReadChange,
        RecordDigest, Signed, backups,
        bucket::{self, BucketFacts},
        rule::template,
    },
};
pub(in crate::machine) use ployz_decide::settings::Admission;
use ployz_decide::settings::{self, Change};
use serde::{Deserialize, Serialize};

use super::directory::{Directory, Fact, Id, binding, invalid};
use crate::machine::LocalMachineRecord;

const MAX_SETTINGS: usize = super::directory::MAX_ITEMS / 4;
const MAX_SETTING_BYTES: usize = super::directory::MAX_BYTES / 16;
/// The part of that room only a change a person just signed may use.
const SIGNED_SETTINGS: usize = MAX_SETTINGS / 4;
const SIGNED_BYTES: usize = MAX_SETTING_BYTES / 4;
/// Room outside the settings budget that only the ends of rules use, half of what
/// `reserve_join` leaves for withdrawals.
const MAX_ENDS: usize = MAX_SETTINGS / 2;
const MAX_END_BYTES: usize = super::directory::MAX_BYTES / 8;
/// A rule and its specs ride in one Waypost fact, beside the setting's signature and
/// the changes it replaces.
pub(crate) const MAX_RULE_BYTES: usize = super::directory::MAX_ITEM - 8 * 1024;
/// A witness part names at most this many changes, so it fits one fact.
const WITNESS_PART: usize = 256;
const WITNESS_PARTS: usize = MAX_SETTINGS.div_ceil(WITNESS_PART);
/// Largest registry login the history takes, as JSON: it keeps every one ever saved.
const MAX_REGISTRY_LOGIN: usize = 8 * 1024;

const MAX_BACKUP_CHANGE: usize = 32 * 1024;

pub(crate) fn fits_backups(approval: &BackupApproval) -> bool {
    serde_json::to_vec(approval).is_ok_and(|bytes| bytes.len() <= MAX_BACKUP_CHANGE)
}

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
    Backups(Box<BackupApproval>),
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
    /// An automatic deploy rule a person signed, with the spec of each of its Services.
    /// Counts only while current trust approves the signature.
    Rule(Box<HeldRule>),
    /// The sealed login every Server pulls one registry's images with.
    RegistryLogin(RegistryLoginChange),
    /// The author's withdrawal `withdrawal` took these exact changes, current here
    /// and signed by Members that have now left, as still current. Counts only
    /// while the author is active. Never a setting of its own.
    Witness {
        withdrawal: Id,
        part: u8,
        settings: BTreeSet<Id>,
    },
}

/// A signed rule and the specs whose digests it approves, keyed by Service.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HeldRule {
    pub rule: RuleId,
    pub signed: Signed<AutoDeployRule>,
    pub templates: BTreeMap<ServiceName, RequestedServiceSpec>,
}

/// Why a Server won't hold a rule.
#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub enum RuleRefusal {
    #[error("its body is not an automatic deploy rule")]
    Body,
    #[error("its body names another rule ID")]
    Id,
    #[error("it is for another Cluster")]
    Cluster,
    #[error("a preview rule's specs can't be held yet")]
    Preview,
    #[error("its specs don't match the Services it approves")]
    Services,
    #[error("the spec of {0} doesn't match the template it approves")]
    Template(ServiceName),
    #[error(
        "it and its specs take {} KiB, and a Cluster holds at most {} KiB per rule; move large config files out of the specs",
        .0.div_ceil(1024),
        MAX_RULE_BYTES / 1024
    )]
    TooLarge(usize),
    #[error("Servers already hold generation {held}, newer than {offered}")]
    Older { held: u64, offered: u64 },
}

impl HeldRule {
    pub(crate) fn new(
        signed: Signed<AutoDeployRule>,
        templates: BTreeMap<ServiceName, RequestedServiceSpec>,
    ) -> Result<Self, RuleRefusal> {
        let rule = serde_json::from_str::<AutoDeployRule>(&signed.body)
            .map_err(|_| RuleRefusal::Body)?
            .rule;
        Ok(Self {
            rule,
            signed,
            templates,
        })
    }

    /// The rule's body, unverified: who signed it is read against trust only when a read
    /// counts it.
    pub(crate) fn body(&self) -> Result<AutoDeployRule, RuleRefusal> {
        serde_json::from_str(&self.signed.body).map_err(|_| RuleRefusal::Body)
    }

    /// Whether this rule, at `generation`, may replace `heads`: each is older or this very
    /// rule. A restatement settles Servers that each took it, and changes nothing.
    pub(crate) fn supersedes<'h>(
        &self,
        generation: u64,
        heads: impl IntoIterator<Item = &'h HeldRule>,
    ) -> bool {
        generation > 0
            && heads.into_iter().all(|head| {
                head == self || head.body().is_ok_and(|head| head.generation < generation)
            })
    }

    /// Check what a Server can check without trust: the body names this rule in
    /// `cluster`, every Service has exactly the spec whose template the rule approves,
    /// and the whole fits [`MAX_RULE_BYTES`]. Returns the body.
    pub(crate) fn fits(&self, cluster: SealingPublicKey) -> Result<AutoDeployRule, RuleRefusal> {
        let size = serde_json::to_vec(self)
            .map_err(|_| RuleRefusal::Body)?
            .len();
        if size > MAX_RULE_BYTES {
            return Err(RuleRefusal::TooLarge(size));
        }
        let body = self.body()?;
        if body.rule != self.rule {
            return Err(RuleRefusal::Id);
        }
        if body.cluster != cluster {
            return Err(RuleRefusal::Cluster);
        }
        if body.preview.is_some() {
            return Err(RuleRefusal::Preview);
        }
        if !body
            .services
            .iter()
            .map(|service| &service.name)
            .eq(self.templates.keys())
        {
            return Err(RuleRefusal::Services);
        }
        for service in &body.services {
            let Some(spec) = self.templates.get(&service.name) else {
                return Err(RuleRefusal::Services);
            };
            if template(spec, &body.namespace).ok() != Some(service.template) {
                return Err(RuleRefusal::Template(service.name.clone()));
            }
        }
        Ok(body)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Subject<'a> {
    Name,
    Doors,
    Bucket(Option<BucketPlace>),
    Backups,
    Certificate(&'a CertificateHost),
    Ingress(&'a Member),
    Rule(RuleId),
    RegistryLogin(&'a str),
    Witness,
}

impl Value {
    /// Whether this release reads settings of `kind`, their key on the wire. Serde names a
    /// variant it doesn't have before it reads what the variant holds.
    pub(super) fn knows(kind: &str) -> bool {
        serde_json::from_value::<Self>(serde_json::json!({ kind: null }))
            .err()
            .is_none_or(|error| !error.to_string().starts_with("unknown variant"))
    }

    fn subject(&self) -> Subject<'_> {
        match self {
            Self::Name(_) => Subject::Name,
            Self::Doors(_) => Subject::Doors,
            Self::Bucket(approval) => Subject::Bucket(bucket::place(approval)),
            Self::Backups(_) => Subject::Backups,
            Self::Certificate { host, .. } => Subject::Certificate(host),
            Self::Ingress { member, .. } => Subject::Ingress(member),
            Self::Rule(held) => Subject::Rule(held.rule),
            Self::RegistryLogin(change) => Subject::RegistryLogin(change.host()),
            Self::Witness { .. } => Subject::Witness,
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
                | Self::RegistryLogin(RegistryLoginChange::Remove(_))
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

impl Change for Setting {
    type Id = Id;
    type Value = Value;

    fn after(&self) -> &BTreeSet<Id> {
        &self.after
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn value(&self) -> &Value {
        &self.value
    }

    fn same_subject(&self, other: &Self) -> bool {
        self.value.subject() == other.value.subject()
    }

    fn clears(&self) -> bool {
        self.value.clears()
    }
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

/// A departed author can still narrow. Only a held withdrawal of its exact
/// binding proves it was ever a Member.
fn departed(history: &Directory, author: &Member) -> bool {
    history
        .facts
        .iter()
        .any(|f| matches!(f, Fact::Deny(d) if d.matches(author)))
}

fn witness(item: &Setting) -> bool {
    named(item).is_some()
}

fn named(item: &Setting) -> Option<&BTreeSet<Id>> {
    match &item.value {
        Value::Witness { settings, .. } => Some(settings),
        Value::Name(_)
        | Value::Doors(_)
        | Value::Bucket(_)
        | Value::Backups(_)
        | Value::Certificate { .. }
        | Value::Ingress { .. }
        | Value::RegistryLogin(_)
        | Value::Rule(_) => None,
    }
}

fn settings(history: &Directory) -> impl Iterator<Item = (&Id, &Setting)> + Clone {
    history
        .index
        .keys()
        .filter_map(|id| Some((id, setting(history, id)?)))
}

fn heads<'d>(history: &'d Directory, subject: Subject<'_>) -> Vec<(&'d Id, &'d Setting)> {
    settings::heads(settings(history), |s| s.value.subject() == subject)
}

/// Whose room a change takes. Every replica reads the same answer from the change and the
/// changes it replaces.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::machine) enum Share {
    /// Membership's room, so a full budget never stops a withdrawal.
    Witness,
    End,
    Signed,
    /// Anything an Operator can write with no new signature, a signed value that only
    /// restates one it replaces included.
    Unsigned,
}

#[derive(Clone, Copy, Debug)]
struct Left {
    count: usize,
    bytes: usize,
}

impl Left {
    fn take(&mut self, size: usize) -> bool {
        let left = self.count.checked_sub(1).zip(self.bytes.checked_sub(size));
        if let Some((count, bytes)) = left {
            *self = Self { count, bytes };
        }
        left.is_some()
    }
}

/// The room a history has left for settings.
#[derive(Clone, Copy, Debug)]
pub(in crate::machine) struct SettingRoom {
    settings: Left,
    ends: Left,
}

impl SettingRoom {
    /// Take what a change needs. A change that does not fit takes nothing.
    pub(in crate::machine) fn take(&mut self, share: Share, item: &Setting) -> io::Result<bool> {
        let left = match share {
            Share::Witness => return Ok(true),
            Share::End => &mut self.ends,
            Share::Signed | Share::Unsigned => &mut self.settings,
        };
        Ok(left.take(serde_json::to_vec(item)?.len()))
    }

    /// Whether signed changes still have the part kept for them. Only a writer asks, so
    /// replicas take the same changes as Servers that keep no such part.
    pub(in crate::machine) fn keeps_signed(&self) -> bool {
        self.settings.count >= SIGNED_SETTINGS && self.settings.bytes >= SIGNED_BYTES
    }
}

impl Directory {
    /// Whose room `item` takes. Every change in its `after` must be held.
    pub(in crate::machine) fn share(&self, item: &Setting) -> Share {
        let restated = || {
            item.after
                .iter()
                .filter_map(|id| setting(self, id))
                .any(|prior| prior.value == item.value)
        };
        match &item.value {
            Value::Witness { .. } => Share::Witness,
            Value::Bucket(_) | Value::Backups(_) | Value::Rule(_) if restated() => Share::Unsigned,
            Value::Rule(held) if held.body().is_ok_and(|body| body.ended) => Share::End,
            Value::Bucket(_) | Value::Backups(_) | Value::Rule(_) => Share::Signed,
            Value::Name(_)
            | Value::Doors(_)
            | Value::Certificate { .. }
            | Value::Ingress { .. }
            | Value::RegistryLogin(_) => Share::Unsigned,
        }
    }

    /// Settings may never take the room membership keeps for withdrawals.
    pub(in crate::machine) fn setting_room(&self) -> io::Result<SettingRoom> {
        let mut room = SettingRoom {
            settings: Left {
                count: MAX_SETTINGS,
                bytes: MAX_SETTING_BYTES,
            },
            ends: Left {
                count: MAX_ENDS,
                bytes: MAX_END_BYTES,
            },
        };
        for (_, item) in settings(self) {
            room.take(self.share(item), item)?;
        }
        Ok(room)
    }
}

impl LocalMachineRecord {
    fn active(&self, member: &Member) -> bool {
        self.journal_active
            .iter()
            .any(|row| Member::from(row) == *member)
    }

    /// Check a change against `history`, which may hold changes staged beside it.
    /// `vouched` is whether an accepted change that counts names it, which lets a
    /// departed author's change in as history. Only a read decides it counts.
    pub(in crate::machine) fn admit_setting(
        &self,
        item: &Setting,
        history: &Directory,
        vouched: bool,
    ) -> Admission {
        if !item.signed(self) {
            return Admission::Refuse;
        }
        let active = self.active(&item.author) || (vouched && !witness(item));
        let departed = || departed(history, &item.author);
        let priors = item.after.iter().map(|id| setting(history, id));
        let admission = settings::admit(item, active, departed, priors.clone());
        if admission != Admission::Accept {
            return admission;
        }
        let mut floor = 0;
        for prior in priors.clone().flatten() {
            if let (Value::Bucket(approval), Some(cluster)) =
                (&prior.value, self.membership_cluster)
            {
                let Ok(held) = bucket::installed(approval, cluster) else {
                    return Admission::Refuse;
                };
                floor = floor.max(held.record.generation);
            }
        }
        let valid = match &item.value {
            Value::Doors(Some(doors)) => doors.is_known(),
            // Current trust decides whether it counts when read, so a successor
            // never waits on a predecessor whose Device has since left.
            Value::Bucket(approval) => self.membership_cluster.is_some_and(|cluster| {
                bucket::installed(approval, cluster)
                    .is_ok_and(|held| held.record.generation > floor)
            }),
            Value::Backups(approval) => self.membership_cluster.is_some_and(|cluster| {
                backups::read_unverified(approval, cluster).is_ok() && fits_backups(approval)
            }),
            Value::Ingress { member, .. } => *member == item.author,
            // Current trust decides whether it counts when read, as a bucket's does.
            Value::Rule(held) => self.membership_cluster.is_some_and(|cluster| {
                held.fits(cluster).is_ok_and(|body| {
                    held.supersedes(
                        body.generation,
                        priors
                            .clone()
                            .flatten()
                            .filter_map(|prior| match &prior.value {
                                Value::Rule(prior) => Some(&**prior),
                                Value::Name(_)
                                | Value::Doors(_)
                                | Value::Bucket(_)
                                | Value::Backups(_)
                                | Value::Certificate { .. }
                                | Value::Ingress { .. }
                                | Value::RegistryLogin(_)
                                | Value::Witness { .. } => None,
                            }),
                    )
                })
            }),
            Value::Witness {
                withdrawal,
                part,
                settings: named,
            } => {
                usize::from(*part) < WITNESS_PARTS
                    && !named.is_empty()
                    && named.len() <= WITNESS_PART
                    && matches!(history.get(withdrawal), Some(Fact::Deny(d)) if d.author == item.author)
                    && !settings(history).any(|(_, held)| {
                        matches!(&held.value, Value::Witness { withdrawal: w, part: p, .. }
                            if w == withdrawal && p == part)
                    })
            }
            Value::RegistryLogin(change) => {
                serde_json::to_vec(change).is_ok_and(|bytes| bytes.len() <= MAX_REGISTRY_LOGIN)
            }
            Value::Name(_) | Value::Doors(None) | Value::Certificate { .. } => true,
        };
        if valid {
            Admission::Accept
        } else {
            Admission::Refuse
        }
    }

    fn speaks(&self, item: &Setting, history: &Directory) -> bool {
        self.active(&item.author) || (item.value.clears() && departed(history, &item.author))
    }

    /// A change a departed author signed that no active Member witnessed. It
    /// may enter only as history of a change that counts.
    pub(in crate::machine) fn tentative(&self, item: &Setting) -> bool {
        !self.active(&item.author) && !item.value.clears() && !witness(item)
    }

    pub(in crate::machine) fn vouched<'a>(
        &self,
        history: &'a Directory,
        candidates: impl Iterator<Item = (&'a Id, &'a Setting)> + Clone,
    ) -> BTreeSet<Id> {
        let known: BTreeMap<&Id, &Setting> = settings(history).chain(candidates.clone()).collect();
        let roots = candidates
            .filter(|(_, item)| self.speaks(item, history) && !witness(item))
            .map(|(id, _)| id)
            .chain(
                known
                    .values()
                    .copied()
                    .filter(|item| self.active(&item.author))
                    .filter_map(named)
                    .flatten(),
            );
        settings::vouched(roots, |id| known.get(id).copied())
    }

    /// The generation and `after` of a write of `value`, or `None` when it would
    /// change nothing. It names every head, so it settles a conflict and a head
    /// that stopped counting.
    pub(in crate::machine) fn setting_next(&self, value: &Value) -> Option<(u64, BTreeSet<Id>)> {
        let counts = self.counts();
        settings::next_counted(&heads(&self.history, value.subject()), value, |id, s| {
            counts.counts(id, s)
        })
    }

    /// Whether every held head of `value`'s subject counts and already holds it.
    pub(in crate::machine) fn reads(&self, value: &Value) -> bool {
        self.one(&heads(&self.history, value.subject()), "setting") == Ok(Some(value))
    }

    fn counts(&self) -> Counts<'_> {
        let witnessed = settings(&self.history)
            .filter(|(_, item)| self.active(&item.author))
            .filter_map(|(_, item)| named(item))
            .flatten()
            .copied()
            .collect();
        Counts {
            record: self,
            witnessed,
            installed: None,
        }
    }

    fn one<'d>(
        &self,
        heads: &[(&Id, &'d Setting)],
        what: &'static str,
    ) -> Result<Option<&'d Value>, SettingConflict> {
        self.one_counted(&self.counts(), heads, what)
    }

    fn one_counted<'d>(
        &self,
        counts: &Counts<'_>,
        heads: &[(&Id, &'d Setting)],
        what: &'static str,
    ) -> Result<Option<&'d Value>, SettingConflict> {
        settings::counted(heads, |id, s| counts.counts(id, s))
            .map_err(|settings::Conflict| SettingConflict(what))
    }

    /// The witness a withdrawal of `target` commits with it: every current
    /// positive change whose author is leaving or has left. That restates what an
    /// earlier withdrawal witnessed once its own author leaves. A role is never
    /// witnessed, since only its own Member speaks for it.
    pub(in crate::machine) fn witnesses(
        &self,
        target: &super::directory::Withdrawal,
        withdrawal: Id,
    ) -> io::Result<Vec<Fact>> {
        let counts = self.counts();
        let current: Vec<Id> = settings::heads(settings(&self.history), |s| !witness(s))
            .into_iter()
            .filter(|(id, s)| {
                !s.value.clears()
                    && !matches!(s.value, Value::Ingress { .. })
                    && (target.matches(&s.author)
                        || self.removes_member(s.author.id, Some(s.author.public_key)))
                    && counts.counts(id, s)
            })
            .map(|(id, _)| *id)
            .collect();
        current
            .chunks(WITNESS_PART)
            .zip(0u8..)
            .map(|(named, part)| {
                let value = Value::Witness {
                    withdrawal,
                    part,
                    settings: named.iter().copied().collect(),
                };
                Ok(Fact::Setting(Box::new(Setting::issue(
                    self,
                    1,
                    BTreeSet::new(),
                    value,
                )?)))
            })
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
                match self.one(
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

    /// The head of `subject` with the latest logical revision, then the higher author ID:
    /// every Server that holds the same changes picks the same one, and none waits on a
    /// conflict.
    fn latest(&self, subject: Subject<'_>) -> Option<&Value> {
        let counts = self.counts();
        heads(&self.history, subject)
            .into_iter()
            .filter(|(id, s)| counts.counts(id, s))
            .max_by(|(a_id, a), (b_id, b)| {
                (a.generation, a.author.id.as_str(), a_id).cmp(&(
                    b.generation,
                    b.author.id.as_str(),
                    b_id,
                ))
            })
            .map(|(_, latest)| &latest.value)
    }

    /// The [`Self::latest`] name. A display value only, never authority.
    #[must_use]
    pub fn cluster_name(&self) -> Option<ClusterName> {
        match self.latest(Subject::Name)? {
            Value::Name(name) => Some(name.clone()),
            Value::Doors(_)
            | Value::Bucket(_)
            | Value::Backups(_)
            | Value::Certificate { .. }
            | Value::Ingress { .. }
            | Value::RegistryLogin(_)
            | Value::Rule(_)
            | Value::Witness { .. } => None,
        }
    }

    /// The [`Self::latest`] login for registry `host`, so two people who save at once never
    /// stop its pulls.
    pub(crate) fn registry_login(&self, host: &str) -> Option<&SealedLogin> {
        match self.latest(Subject::RegistryLogin(host))? {
            Value::RegistryLogin(RegistryLoginChange::Save(login)) => Some(login),
            Value::RegistryLogin(RegistryLoginChange::Remove(_))
            | Value::Name(_)
            | Value::Doors(_)
            | Value::Bucket(_)
            | Value::Backups(_)
            | Value::Certificate { .. }
            | Value::Ingress { .. }
            | Value::Rule(_)
            | Value::Witness { .. } => None,
        }
    }

    /// The login kept for the registry Docker pulls `image` from. An image that names its
    /// registry in capitals gets it too: opening it says what to write instead.
    pub(crate) fn image_login(&self, image: &str) -> Option<&SealedLogin> {
        match ployz_core::login_host(image) {
            Ok(host) => self.registry_login(host),
            Err(ployz_core::UppercaseHost) => {
                self.registry_login(&ployz_core::image_registry(image)?.to_lowercase())
            }
        }
    }

    /// Whether a login was ever saved: the history keeps a removed one too.
    pub(crate) fn ever_kept_a_login(&self) -> bool {
        !self.registries().is_empty()
    }

    /// The registries this Cluster ever kept a login for, each with whether it does now.
    pub(crate) fn registries(&self) -> BTreeMap<&str, bool> {
        settings(&self.history)
            .filter_map(|(_, item)| match item.value.subject() {
                Subject::RegistryLogin(host) => Some(host),
                Subject::Name
                | Subject::Doors
                | Subject::Bucket(_)
                | Subject::Backups
                | Subject::Certificate(_)
                | Subject::Ingress(_)
                | Subject::Rule(_)
                | Subject::Witness => None,
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|host| (host, self.registry_login(host).is_some()))
            .collect()
    }

    pub(crate) fn cluster_doors(&self) -> Result<Declared<IngressDoors>, SettingConflict> {
        Ok(
            match self.one(&heads(&self.history, Subject::Doors), "Doors")? {
                None => Declared::Missing,
                Some(Value::Doors(None)) => Declared::Cleared,
                Some(Value::Doors(Some(doors))) => Declared::Set(doors.clone()),
                Some(
                    Value::Name(_)
                    | Value::Bucket(_)
                    | Value::Backups(_)
                    | Value::Certificate { .. }
                    | Value::Ingress { .. }
                    | Value::RegistryLogin(_)
                    | Value::Rule(_)
                    | Value::Witness { .. },
                ) => {
                    return Err(SettingConflict("Doors"));
                }
            },
        )
    }

    pub(crate) fn bucket_places(&self) -> BTreeSet<BucketPlace> {
        settings(&self.history)
            .filter_map(|(_, item)| match item.value.subject() {
                Subject::Bucket(place) => place,
                Subject::Name
                | Subject::Doors
                | Subject::Backups
                | Subject::Certificate(_)
                | Subject::Ingress(_)
                | Subject::Rule(_)
                | Subject::RegistryLogin(_)
                | Subject::Witness => None,
            })
            .collect()
    }

    pub(crate) fn backup_changes(
        &self,
        installed: &BTreeSet<RecordDigest>,
    ) -> Vec<(ReadChange, bool)> {
        let Some(cluster) = self.membership_cluster else {
            return Vec::new();
        };
        let trusted = self.trusted_keys();
        let facts = BucketFacts {
            cluster: Some(cluster),
            trusted: &trusted,
        };
        settings(&self.history)
            .filter_map(|(_, item)| match &item.value {
                Value::Backups(approval) => {
                    let read = backups::read_unverified(approval, cluster).ok()?;
                    let counts = installed.contains(&read.digest)
                        || backups::verify(approval, &facts).is_ok();
                    Some((read, counts))
                }
                Value::Name(_)
                | Value::Doors(_)
                | Value::Bucket(_)
                | Value::Certificate { .. }
                | Value::Ingress { .. }
                | Value::RegistryLogin(_)
                | Value::Rule(_)
                | Value::Witness { .. } => None,
            })
            .collect()
    }

    pub(crate) fn highest_signed_bucket_generation(&self, place: &BucketPlace) -> Option<u64> {
        let cluster = self.membership_cluster?;
        heads(&self.history, Subject::Bucket(Some(place.clone())))
            .into_iter()
            .filter_map(|(_, item)| match &item.value {
                Value::Bucket(approval) => {
                    Some(bucket::installed(approval, cluster).ok()?.record.generation)
                }
                Value::Name(_)
                | Value::Doors(_)
                | Value::Backups(_)
                | Value::Certificate { .. }
                | Value::Ingress { .. }
                | Value::RegistryLogin(_)
                | Value::Rule(_)
                | Value::Witness { .. } => None,
            })
            .max()
    }

    pub(crate) fn bucket_approval(
        &self,
        place: &BucketPlace,
        installed: Option<RecordDigest>,
    ) -> Result<Option<BucketApproval>, SettingConflict> {
        let counts = Counts {
            installed,
            ..self.counts()
        };
        match self.one_counted(
            &counts,
            &heads(&self.history, Subject::Bucket(Some(place.clone()))),
            "backup bucket",
        )? {
            None => Ok(None),
            Some(Value::Bucket(approval)) => Ok(Some(BucketApproval::clone(approval))),
            Some(
                Value::Name(_)
                | Value::Doors(_)
                | Value::Backups(_)
                | Value::Certificate { .. }
                | Value::Ingress { .. }
                | Value::RegistryLogin(_)
                | Value::Rule(_)
                | Value::Witness { .. },
            ) => Err(SettingConflict("backup bucket")),
        }
    }

    /// The rule this Cluster holds under `id`, signed by a key trusted now. Two people can each
    /// sign one while the Servers that took the other's are off. Every Server then picks the
    /// same of the two: the newer generation, else the one that ends the rule, else the one
    /// signed last.
    pub(crate) fn held_rule(&self, id: RuleId) -> Result<Option<HeldRule>, SettingConflict> {
        let conflict = || SettingConflict("automatic deploy rule");
        let heads = heads(&self.history, Subject::Rule(id));
        let counts = self.counts();
        if heads.iter().any(|(id, item)| !counts.counts(id, item)) {
            return Err(conflict());
        }
        let mut newest = None;
        for held in self.rule_heads(id) {
            let body = held.body().map_err(|_| conflict())?;
            let order = (
                body.generation,
                body.ended,
                body.issued_at,
                held.signed.body.clone(),
            );
            if newest.as_ref().is_none_or(|(first, _)| *first < order) {
                newest = Some((order, held));
            }
        }
        Ok(newest.map(|(_, held)| held))
    }

    /// Every head Servers hold for rule `id`, counted or not.
    pub(crate) fn rule_heads(&self, id: RuleId) -> Vec<HeldRule> {
        heads(&self.history, Subject::Rule(id))
            .into_iter()
            .filter_map(|(_, setting)| match &setting.value {
                Value::Rule(held) => Some(HeldRule::clone(held)),
                Value::Name(_)
                | Value::Doors(_)
                | Value::Bucket(_)
                | Value::Backups(_)
                | Value::Certificate { .. }
                | Value::Ingress { .. }
                | Value::RegistryLogin(_)
                | Value::Witness { .. } => None,
            })
            .collect()
    }

    /// Every rule this Cluster holds that counts, skipping one whose head no longer does.
    pub(crate) fn held_rules(&self) -> Vec<HeldRule> {
        let ids: BTreeSet<RuleId> = settings(&self.history)
            .filter_map(|(_, item)| match &item.value {
                Value::Rule(held) => Some(held.rule),
                Value::Name(_)
                | Value::Doors(_)
                | Value::Bucket(_)
                | Value::Backups(_)
                | Value::Certificate { .. }
                | Value::Ingress { .. }
                | Value::RegistryLogin(_)
                | Value::Witness { .. } => None,
            })
            .collect();
        ids.into_iter()
            .filter_map(|id| self.held_rule(id).ok().flatten())
            .collect()
    }

    pub(crate) fn certificate_policy(
        &self,
        host: &CertificateHost,
    ) -> Result<CertificatePolicy, SettingConflict> {
        let what = "manual certificate";
        let heads = heads(&self.history, Subject::Certificate(host));
        let state = match self.one(&heads, what)? {
            None => Declared::Missing,
            Some(Value::Certificate {
                fingerprint: None, ..
            }) => Declared::Cleared,
            Some(Value::Certificate {
                fingerprint: Some(fingerprint),
                ..
            }) => Declared::Set(*fingerprint),
            Some(
                Value::Name(_)
                | Value::Doors(_)
                | Value::Bucket(_)
                | Value::Backups(_)
                | Value::Ingress { .. }
                | Value::RegistryLogin(_)
                | Value::Rule(_)
                | Value::Witness { .. },
            ) => {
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

struct Counts<'r> {
    record: &'r LocalMachineRecord,
    witnessed: BTreeSet<Id>,
    installed: Option<RecordDigest>,
}

impl Counts<'_> {
    /// A change counts when it only narrows, its author has not left, this
    /// replica took it before it learned the author left, or an active Member
    /// witnessed it. A bucket counts while current trust approves it, or when it is
    /// exactly the record this Server installed.
    fn counts(&self, id: &Id, item: &Setting) -> bool {
        let record = self.record;
        let author = &item.author;
        let standing = item.value.clears()
            || !record.removes_member(author.id, Some(author.public_key))
            || record
                .history
                .facts
                .iter()
                .position(|f| matches!(f, Fact::Deny(d) if d.matches(author)))
                .zip(record.history.index.get(id))
                .is_some_and(|(denied, at)| at < &denied)
            || (self.witnessed.contains(id) && !matches!(item.value, Value::Ingress { .. }));
        standing
            && match &item.value {
                Value::Bucket(approval) => {
                    bucket::verify(
                        approval,
                        &BucketFacts {
                            cluster: record.membership_cluster,
                            trusted: &record.trusted_keys(),
                        },
                    )
                    .is_ok()
                        || self.installed.zip(record.membership_cluster).is_some_and(
                            |(installed, cluster)| {
                                bucket::installed(approval, cluster)
                                    .is_ok_and(|held| held.digest == installed)
                            },
                        )
                }
                Value::Rule(held) => record.membership_cluster.is_some_and(|cluster| {
                    let mut budget = ployz_core::authority::Budget::default();
                    let trusted = record.trusted_keys();
                    budget.charge(&held.signed, &trusted).is_ok_and(|charged| {
                        ployz_core::authority::rule::verify_signature(charged, Some(cluster))
                            .is_ok()
                    })
                }),
                Value::Name(_)
                | Value::Doors(_)
                | Value::Backups(_)
                | Value::Certificate { .. }
                | Value::Ingress { .. }
                | Value::RegistryLogin(_)
                | Value::Witness { .. } => true,
            }
    }
}
