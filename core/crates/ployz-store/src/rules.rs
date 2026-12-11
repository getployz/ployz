//! The rules an Environment's authored configuration keeps as a whole, which no
//! single Setting can check alone: a Volume without Shared Writes has one writer
//! and no Service that updates start-first mounts it, a Service that mounts a
//! Volume counts its replicas in one region, variables never reference each other
//! in a cycle. A Config takes no part in cycles: nothing references a Config.
//!
//! Every write of Working State passes
//! [`check_write`]. It refuses only a problem the write adds: an Environment that
//! already breaks a rule — saved before the rule existed, or copied from a Parent
//! that does — keeps editing and deploying, and a Deploy never re-checks.
//!
//! A reference to a Service or variable that isn't there breaks no rule, so nothing
//! refuses it: [`broken`] reports each one, and a Deploy leaves out what reads it.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::config::{
    SavedConfigIntent, SavedEnvironmentIntent, SavedServiceIntent, SavedVolumeIntent,
    ServiceUpdateOrder, ValuePart, ValuePartOwner, VolumeKind, provides_built_in,
};
use ployz_core::{ConfigFileName, ConfigName, RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::error;
use crate::followup::{FollowUp, Place, Storage};
use crate::scope::{Environment, EnvironmentSummary};

/// A variable or Config file reference to a Service or variable that isn't there.
/// Nothing refuses one; a Deploy leaves out what reads it and warns.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct BrokenReference {
    #[serde(flatten)]
    #[ts(flatten)]
    pub at: ReferenceAt,
    /// The variable it reads, such as `URL` in `${{ redis.URL }}`.
    pub reads: String,
    #[serde(flatten)]
    #[ts(flatten)]
    pub missing: Missing,
}

/// Where a reference is written.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum ReferenceAt {
    Variable {
        service: ServiceName,
        variable: String,
    },
    File {
        config: ConfigName,
        file: ConfigFileName,
    },
}

/// What a broken reference reads that isn't there.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "missing", rename_all = "snake_case")]
pub enum Missing {
    /// The Service it reads was removed. `from` is its name, none once no record
    /// names it.
    Service { from: Option<ServiceName> },
    /// The Service `from` has no variable it reads.
    Variable { from: ServiceName },
}

impl std::fmt::Display for ReferenceAt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Variable { service, variable } => write!(f, "{service}.env.{variable}"),
            Self::File { config, file } => write!(f, "{config}/{file}"),
        }
    }
}

impl std::fmt::Display for BrokenReference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { at, reads, missing } = self;
        match missing {
            Missing::Service { from: Some(from) } => {
                write!(f, "{at} references {from}, which was removed")
            }
            Missing::Service { from: None } => write!(f, "{at} references a removed Service"),
            Missing::Variable { from } => {
                write!(f, "{at} references {from}.{reads}, which doesn't exist")
            }
        }
    }
}

/// Each reference in `working` to a Service or variable that isn't there: Services'
/// variables, then Config files, each once, a removed Service once per variable or
/// file; `names` names a removed one by lineage.
pub(crate) fn broken(
    working: &SavedEnvironmentIntent,
    names: &BTreeMap<String, String>,
) -> Vec<BrokenReference> {
    let named = |slug: &str| ServiceName::parse(slug).ok();
    dangling(working)
        .into_iter()
        .filter_map(|Dangling { at, reads, wants }| {
            Some(BrokenReference {
                at: match at {
                    Referrer::Variable(service, variable) => ReferenceAt::Variable {
                        service: named(&service.slug)?,
                        variable: variable.to_owned(),
                    },
                    Referrer::File(config, file) => ReferenceAt::File {
                        config: config.name.clone(),
                        file: file.clone(),
                    },
                },
                reads: reads.to_owned(),
                missing: match wants {
                    Wants::Service(lineage) => Missing::Service {
                        from: names.get(&lineage).and_then(|name| named(name)),
                    },
                    Wants::Variable { owner } => Missing::Variable {
                        from: named(service(working, &owner).map_or_else(
                            || names.get(&owner).map(String::as_str),
                            |owner| Some(owner.slug.as_str()),
                        )?)?,
                    },
                },
            })
        })
        .fold(Vec::new(), |mut found, reference| {
            let repeat = found.iter().any(|seen: &BrokenReference| {
                seen.at == reference.at
                    && seen.missing == reference.missing
                    && (seen.reads == reference.reads
                        || matches!(reference.missing, Missing::Service { .. }))
            });
            if !repeat {
                found.push(reference);
            }
            found
        })
}

/// [`broken`] in `environment`, naming a removed Service as it was last called
/// there, else as `names` does.
pub(crate) fn broken_in(
    environment: &Environment,
    mut names: BTreeMap<String, String>,
) -> Vec<BrokenReference> {
    names.extend(environment.removed_names());
    broken(&environment.working, &names)
}

/// The lineage of each Service a reference of `working` reads that isn't in it.
pub(crate) fn removed_lineages(working: &SavedEnvironmentIntent) -> BTreeSet<String> {
    dangling(working)
        .into_iter()
        .filter_map(|dangling| match dangling.wants {
            Wants::Service(lineage) => Some(lineage),
            Wants::Variable { .. } => None,
        })
        .collect()
}

/// What the rules read of one Environment.
#[derive(Clone, Copy)]
pub(crate) struct Facts<'a> {
    pub(crate) working: &'a SavedEnvironmentIntent,
}

/// Refuse a write that turns `before` into `after` if `after` breaks a rule that
/// neither `before` nor `inherited` already broke. `inherited` is what the write
/// copies or restores — the Environment a Copy is made from, the other side of a
/// Sync, the Head a Discard returns to — so what it brings along is not new.
///
/// # Errors
/// The first problem the write adds, naming what breaks the rule and how to fix
/// it: `conflict` for a second writer of a Volume, or replicas in two regions on one;
/// `invalid_argument` for a reference cycle.
pub(crate) fn check_write(
    environment: &EnvironmentSummary,
    before: Facts<'_>,
    inherited: Option<&SavedEnvironmentIntent>,
    after: Facts<'_>,
) -> Result<(), RpcError> {
    let mut known = problems(before);
    if let Some(working) = inherited {
        known.extend(problems(Facts { working }));
    }
    let added: Vec<Problem> = problems(after)
        .into_iter()
        .filter(|problem| !known.iter().any(|old| old.covers(problem)))
        .collect();
    let Some(first) = added.first() else {
        return Ok(());
    };
    let refusing = Refusing {
        environment,
        before,
        after,
    };
    Err(match first {
        Problem::Writers { volume, replicas } => refusing.writers(volume, *replicas),
        Problem::StartFirst { service, volume } => refusing.start_first(service, volume),
        Problem::Regions { service, volume } => refusing.regions(service, volume, "region"),
        Problem::RowsSplitVolume { service, volume } => refusing.regions(service, volume, "row"),
        Problem::Cycle(members) => refusing.cycle(members),
        Problem::ImageNotBuilt { service, from } => refusing.image_not_built(service, from),
    })
}

/// One way an Environment breaks a rule, by lineage so a Branch copy has the same.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Problem {
    /// A Volume without Shared Writes, by lineage, and how many replicas write it.
    Writers {
        volume: String,
        replicas: u32,
    },
    /// A Service that updates start-first mounts a Volume without Shared Writes, both
    /// by lineage: its old and new replicas would write it at once.
    StartFirst {
        service: String,
        volume: String,
    },
    /// A Service counts its replicas in several regions and mounts a Volume, both by
    /// lineage: the Volume is on one Server.
    Regions {
        service: String,
        volume: String,
    },
    RowsSplitVolume {
        service: String,
        volume: String,
    },
    /// Variables, as (Service lineage, key), that reference each other in a cycle:
    /// one strongly connected group, so an unrelated edit finds the same one.
    Cycle(BTreeSet<(String, String)>),
    ImageNotBuilt {
        service: String,
        from: String,
    },
}

/// A reference in Working State to what isn't there.
struct Dangling<'a> {
    at: Referrer<'a>,
    /// The variable it reads.
    reads: &'a str,
    wants: Wants,
}

/// What holds a reference: a Service's variable, or a Config's file.
enum Referrer<'a> {
    Variable(&'a SavedServiceIntent, &'a str),
    File(&'a SavedConfigIntent, &'a ConfigFileName),
}

/// What a broken reference names that isn't there.
enum Wants {
    /// A Service, by lineage, neither in the Environment nor used live.
    Service(String),
    /// A variable of the Service `owner` (a lineage), which it doesn't have.
    Variable { owner: String },
}

impl Problem {
    /// Whether `self`, already there, accounts for `other`: the same problem, a
    /// Volume with no fewer writers, or a cycle at least as wide.
    fn covers(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Writers { volume, replicas },
                Self::Writers {
                    volume: other,
                    replicas: more,
                },
            ) => volume == other && replicas >= more,
            (Self::Cycle(wide), Self::Cycle(narrow)) => wide.is_superset(narrow),
            _ => self == other,
        }
    }
}

/// Every rule `facts` breaks.
fn problems(facts: Facts<'_>) -> BTreeSet<Problem> {
    let Facts { working, .. } = facts;
    let mut found = BTreeSet::new();
    for volume in working
        .volumes
        .iter()
        .filter(|volume| !volume.shared_writes)
    {
        let replicas = writers(working, &volume.resource_id)
            .iter()
            .map(|service| service.config.replicas.total())
            .sum();
        if replicas > 1 {
            found.insert(Problem::Writers {
                volume: volume.resource_lineage_id.clone(),
                replicas,
            });
        }
    }
    for service in working
        .services
        .iter()
        .filter(|service| service.config.update_order == Some(ServiceUpdateOrder::StartFirst))
    {
        for volume in working.volumes.iter().filter(|volume| {
            !volume.shared_writes
                && service
                    .volume_attachments
                    .iter()
                    .any(|mount| mount.volume_resource_id == volume.resource_id)
        }) {
            found.insert(Problem::StartFirst {
                service: service.lineage_id.clone(),
                volume: volume.resource_lineage_id.clone(),
            });
        }
    }
    for service in &working.services {
        let replicas = &service.config.replicas;
        let problem: fn(String, String) -> Problem =
            if replicas.rows().is_some_and(|rows| rows.len() > 1) {
                |service, volume| Problem::RowsSplitVolume { service, volume }
            } else if replicas.regions().nth(1).is_some() {
                |service, volume| Problem::Regions { service, volume }
            } else {
                continue;
            };
        for volume in working.volumes.iter().filter(|volume| {
            service
                .volume_attachments
                .iter()
                .any(|mount| mount.volume_resource_id == volume.resource_id)
        }) {
            found.insert(problem(
                service.lineage_id.clone(),
                volume.resource_lineage_id.clone(),
            ));
        }
    }
    found.extend(cycles(working).into_iter().map(Problem::Cycle));
    for runs in &working.services {
        let Some(from) = runs.config.source.image_from() else {
            continue;
        };
        let builds = service(working, from).is_some_and(|source| {
            matches!(
                source.config.source,
                ployz_core::config::ServiceSource::Git { .. }
            )
        });
        if !builds {
            found.insert(Problem::ImageNotBuilt {
                service: runs.lineage_id.clone(),
                from: from.to_owned(),
            });
        }
    }
    found
}

/// Each reference of `working` to a Service not in it, or to a variable its Service
/// doesn't have.
fn dangling(working: &SavedEnvironmentIntent) -> Vec<Dangling<'_>> {
    let variables = working.services.iter().flat_map(|referrer| {
        references(referrer).map(move |(key, owner, reads)| {
            (
                Referrer::Variable(referrer, key),
                Some(referrer),
                owner,
                reads,
            )
        })
    });
    let files = working.configs.iter().flat_map(|config| {
        config.files.iter().flat_map(move |(file, content)| {
            content.content.iter().filter_map(move |part| match part {
                ValuePart::Ref { owner, key } => {
                    Some((Referrer::File(config, file), None, owner, key.as_str()))
                }
                ValuePart::Text { .. } => None,
            })
        })
    });
    let mut found = Vec::new();
    for (at, own, owner, reads) in variables.chain(files) {
        let owner = match (owner, own) {
            (ValuePartOwner::Self_, Some(own)) => own,
            (ValuePartOwner::Self_, None) => continue,
            (ValuePartOwner::Service { lineage_id }, _) => match service(working, lineage_id) {
                Some(owner) => owner,
                None => {
                    let wants = Wants::Service(lineage_id.clone());
                    found.push(Dangling { at, reads, wants });
                    continue;
                }
            },
        };
        let has = owner
            .variables
            .iter()
            .any(|variable| variable.key.eq_ignore_ascii_case(reads));
        if !has && !provides_built_in(owner, reads) {
            let wants = Wants::Variable {
                owner: owner.lineage_id.clone(),
            };
            found.push(Dangling { at, reads, wants });
        }
    }
    found
}

/// The Service of `working` with lineage `lineage`.
fn service<'a>(
    working: &'a SavedEnvironmentIntent,
    lineage: &str,
) -> Option<&'a SavedServiceIntent> {
    working
        .services
        .iter()
        .find(|service| service.lineage_id == lineage)
}

/// Each reference in `service`'s variables: (its variable, the owner, the key).
fn references(service: &SavedServiceIntent) -> impl Iterator<Item = (&str, &ValuePartOwner, &str)> {
    service.variables.iter().flat_map(|variable| {
        variable
            .value
            .parts()
            .iter()
            .filter_map(move |part| match part {
                ValuePart::Ref { owner, key } => Some((variable.key.as_str(), owner, key.as_str())),
                ValuePart::Text { .. } => None,
            })
    })
}

/// The groups of variables that reference each other in a cycle, including one
/// that references itself.
// ponytail: a search per variable, O(V·(V+E)); Tarjan if Environments grow to
// thousands of variables.
fn cycles(working: &SavedEnvironmentIntent) -> BTreeSet<BTreeSet<(String, String)>> {
    let mut edges: BTreeMap<(&str, &str), Vec<(&str, &str)>> = BTreeMap::new();
    for service in &working.services {
        for variable in &service.variables {
            edges
                .entry((&service.lineage_id, &variable.key))
                .or_default();
        }
        for (key, owner, wanted) in references(service) {
            let owner = match owner {
                ValuePartOwner::Self_ => service.lineage_id.as_str(),
                ValuePartOwner::Service { lineage_id } => lineage_id,
            };
            edges
                .entry((&service.lineage_id, key))
                .or_default()
                .push((owner, wanted));
        }
    }
    let reach = |from: (&str, &str)| {
        let mut seen = BTreeSet::new();
        let mut next = edges.get(&from).cloned().unwrap_or_default();
        while let Some(node) = next.pop() {
            if seen.insert(node) {
                next.extend(edges.get(&node).into_iter().flatten().copied());
            }
        }
        seen
    };
    let reached: BTreeMap<_, _> = edges.keys().map(|&node| (node, reach(node))).collect();
    reached
        .iter()
        .filter(|(node, seen)| seen.contains(*node))
        .map(|(node, seen)| {
            seen.iter()
                .filter(|other| reached.get(*other).is_some_and(|back| back.contains(node)))
                .map(|&(lineage, key)| (lineage.to_owned(), key.to_owned()))
                .collect()
        })
        .collect()
}

/// The Services of `intent` that mount Volume `id` and run a replica.
fn writers<'a>(intent: &'a SavedEnvironmentIntent, id: &str) -> Vec<&'a SavedServiceIntent> {
    intent
        .services
        .iter()
        .filter(|service| service.config.replicas.total() > 0)
        .filter(|service| {
            service
                .volume_attachments
                .iter()
                .any(|mount| mount.volume_resource_id == id)
        })
        .collect()
}

/// How many replicas of `intent` write Volume `id`.
pub(crate) fn replicas_writing(intent: &SavedEnvironmentIntent, id: &str) -> u32 {
    writers(intent, id)
        .iter()
        .map(|service| service.config.replicas.total())
        .sum()
}

/// `services` by name, comma-separated.
fn slugs(services: &[&SavedServiceIntent]) -> String {
    services
        .iter()
        .map(|service| service.slug.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The refusal of a write that turns `before` into `after`, one way per rule.
struct Refusing<'a> {
    environment: &'a EnvironmentSummary,
    before: Facts<'a>,
    after: Facts<'a>,
}

impl<'a> Refusing<'a> {
    fn place(&self) -> Place {
        Place::of(self.environment)
    }

    fn name(&self, lineage: &str) -> String {
        [self.after, self.before]
            .iter()
            .find_map(|facts| {
                service(facts.working, lineage)
                    .map(|service| service.slug.clone())
                    .or_else(|| {
                        facts
                            .working
                            .configs
                            .iter()
                            .find(|config| config.resource_lineage_id == lineage)
                            .map(|config| format!("Config {}", config.name))
                    })
            })
            .unwrap_or_else(|| "a removed Service".to_owned())
    }

    /// The name of the Volume (lineage) a Service mounts.
    fn volume(&self, lineage: &str) -> String {
        let mut volumes = self.after.working.volumes.iter();
        volumes
            .find(|candidate| candidate.resource_lineage_id == lineage)
            .map(|volume| volume.name.clone())
            .expect("a Volume a Service mounts is in Working State")
    }

    /// A second writer of Volume `volume` (lineage): turning Shared Writes off over
    /// several, a replica more of the one Service mounting it, or another Service.
    fn writers(&self, volume: &str, replicas: u32) -> RpcError {
        let find = |working: &'a SavedEnvironmentIntent| {
            let mut volumes = working.volumes.iter();
            volumes.find(|candidate| candidate.resource_lineage_id == volume)
        };
        let node = find(self.after.working).expect("a Volume with writers is in Working State");
        let was = find(self.before.working);
        let turned_off = was.is_some_and(|was| was.shared_writes);
        let writing = writers(self.after.working, &node.resource_id);
        let old = was
            .map(|was| writers(self.before.working, &was.resource_id))
            .unwrap_or_default();
        let name = &node.name;
        let allow = format!("ployz volume set {name} --shared-writes");
        let allow_here = FollowUp::VolumeAllowSharedWrites {
            volume: name.clone(),
            place: self.place(),
        };
        let (message, next) = match writing.as_slice() {
            _ if turned_off => (
                format!(
                    "{name} is written by {}; leave one Service with 1 replica before turning shared writes off",
                    slugs(&writing)
                ),
                FollowUp::VolumeInspect {
                    volume: name.clone(),
                    place: self.place(),
                },
            ),
            [service] if was.is_none() => (
                format!(
                    "{name} would be attached to {}; set replicas to 1, or add it with shared writes on",
                    service.slug
                ),
                self.add(node),
            ),
            [service] => (
                format!(
                    "{name} is attached to {}; set replicas to 1, or allow shared writes: {allow}",
                    service.slug
                ),
                allow_here,
            ),
            _ if was.is_none() => (
                format!(
                    "{name} would be mounted by {}; add it with shared writes on",
                    slugs(&writing)
                ),
                self.add(node),
            ),
            // Name the Services that mounted it first, else its first.
            [first, ..] => (
                format!(
                    "{name} is already mounted by {}; allow shared writes first: {allow}",
                    if old.is_empty() {
                        first.slug.clone()
                    } else {
                        slugs(&old)
                    }
                ),
                allow_here,
            ),
            [] => unreachable!("more than one writer means a Service writes it"),
        };
        error::conflict(
            message,
            next.within(json!({ "volume": name, "writers": replicas })),
        )
    }

    /// Add Volume `node`, new to this write, with shared writes on.
    fn add(&self, node: &SavedVolumeIntent) -> FollowUp {
        let mounts = self
            .after
            .working
            .services
            .iter()
            .flat_map(|service| {
                service
                    .volume_attachments
                    .iter()
                    .filter(|mount| mount.volume_resource_id == node.resource_id)
                    .map(|mount| format!("{}:{}", service.slug, mount.mount_path))
            })
            .collect();
        let storage = match node.storage {
            VolumeKind::Docker {} => Storage::Docker,
            VolumeKind::Provisioned { maximum_bytes } => {
                Storage::Size(maximum_bytes.to_string().replace(' ', ""))
            }
        };
        FollowUp::VolumeAdd {
            volume: node.name.clone(),
            mounts,
            storage,
            place: self.place(),
        }
    }

    /// Service `service` updates start-first and mounts Volume `volume` (lineages),
    /// which has no Shared Writes.
    fn start_first(&self, service: &str, volume: &str) -> RpcError {
        let service = self.name(service);
        let volume = self.volume(volume);
        let allow = format!("ployz volume set {volume} --shared-writes");
        error::conflict(
            format!(
                "{service} mounts {volume}, and start-first runs two copies on it; set {service}.updateOrder=stop-first, or allow shared writes: {allow}"
            ),
            FollowUp::SetStopFirst {
                service: service.clone(),
                place: self.place(),
            }
            .within(json!({ "service": service, "volume": volume })),
        )
    }

    fn regions(&self, service: &str, volume: &str, place: &str) -> RpcError {
        let service = self.name(service);
        let volume = self.volume(volume);
        error::conflict(
            format!("{volume} is attached to {service}; set replicas in one {place}"),
            FollowUp::VolumeInspect {
                volume: volume.clone(),
                place: self.place(),
            }
            .within(json!({ "service": service, "volume": volume })),
        )
    }

    /// Variables `members` reference each other, or one itself, in a cycle.
    fn cycle(&self, members: &BTreeSet<(String, String)>) -> RpcError {
        let mut names: Vec<String> = members
            .iter()
            .map(|(lineage, key)| format!("{}.{key}", self.name(lineage)))
            .collect();
        names.sort();
        let message = match names.as_slice() {
            [one] => format!("{one} references itself"),
            [rest @ .., last] => format!(
                "{} and {last} reference each other in a cycle",
                rest.join(", ")
            ),
            [] => unreachable!("a cycle has a member"),
        };
        error::invalid(message, json!({ "cycle": names }))
    }

    fn image_not_built(&self, runs: &str, from: &str) -> RpcError {
        let (name, source) = (self.name(runs), self.name(from));
        let was = image_from_lineage(self.before.working, runs) == Some(from);
        let now = service(self.after.working, from);
        let message = match now.map(|now| now.config.source.image_from()) {
            None if was => format!("{name} runs {source}'s image. Change {name}'s source first."),
            None => format!("{name} can only run the image of a Service in this Environment."),
            Some(Some(root)) if was => format!(
                "{name} runs {source}'s image, so {source} can't run {}'s.",
                self.name(root)
            ),
            Some(Some(root)) => format!(
                "{source} runs {}'s image. Use {} instead.",
                self.name(root),
                self.name(root)
            ),
            Some(None) if was => {
                format!("{name} runs {source}'s image, so {source} must build from a repository.")
            }
            Some(None) => {
                format!("{source} doesn't build from a repository. Choose a Service that does.")
            }
        };
        error::invalid(message, json!({ "service": name, "imageFrom": source }))
    }
}

fn image_from_lineage<'a>(working: &'a SavedEnvironmentIntent, lineage: &str) -> Option<&'a str> {
    service(working, lineage)?.config.source.image_from()
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
pub(crate) mod tests {
    use ployz_core::config::{
        PlainText, Replicas, SavedEnvironmentIntent, ValueFingerprint, ValuePart, ValuePartOwner,
        VariableValue, VolumeAttachment,
    };
    use ployz_core::{RpcError, RpcErrorCode, ServiceName};
    use serde_json::{Value, json};

    use crate::{
        Actor, Change, ConfigStore, CreateProject, CreateService, CreateVolume, Edit,
        EnvironmentId, EnvironmentName, EnvironmentRef, Mount, OrganizationId, ProjectId,
        ProjectName, RemoveService, ServiceLineageId, SettingPath, VolumeId, VolumeName,
    };

    fn uuid(n: u8) -> String {
        format!("00000000-0000-4000-8000-0000000000{n:02}")
    }

    /// Production: `db`, which mounts Volume `data`, and `redis`.
    fn shop() -> (ConfigStore, Actor) {
        let store =
            ConfigStore::open("sqlite::memory:", crate::SealingKey::new(b"test").unwrap()).unwrap();
        let who = Actor::system(OrganizationId::parse("org").unwrap());
        store
            .write(
                &who,
                &CreateProject {
                    id: ProjectId::parse(uuid(1)).unwrap(),
                    name: ProjectName::parse("shop").unwrap(),
                    default_environment: EnvironmentId::parse(uuid(2)).unwrap(),
                    region: None,
                },
            )
            .unwrap();
        for (n, name) in [(3, "db"), (4, "redis")] {
            store
                .write(
                    &who,
                    &CreateService {
                        id: ServiceLineageId::parse(uuid(n)).unwrap(),
                        environment: EnvironmentRef::default(),
                        name: ServiceName::parse(name).unwrap(),
                        image: Some("postgres:17".into()),
                        template: None,
                    },
                )
                .unwrap();
        }
        store
            .write(
                &who,
                &CreateVolume {
                    id: VolumeId::parse(uuid(5)).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: VolumeName::parse("data").unwrap(),
                    storage: ployz_core::config::VolumeKind::Docker {},
                    mounts: vec![Mount {
                        service: ServiceName::parse("db").unwrap(),
                        path: "/data".into(),
                    }],
                    shared_writes: false,
                    storage_locked: false,
                    restored_from: None,
                },
            )
            .unwrap();
        (store, who)
    }

    /// Write production's Working State as `change` leaves it, past every rule:
    /// how an Environment saved before a rule existed looks.
    pub(crate) fn seed(
        store: &ConfigStore,
        who: &Actor,
        change: impl FnOnce(&mut SavedEnvironmentIntent),
    ) {
        store
            .storage
            .write(|tx| {
                let mut environment = crate::scope::lock(tx, who, &EnvironmentRef::default())?;
                change(&mut environment.working);
                crate::storage::ranked::take(crate::storage::ranked::Lock::environment(
                    &environment.summary.id,
                ));
                tx.execute(
                    "UPDATE config_environment SET working = ?1 WHERE id = ?2",
                    &[
                        serde_json::to_string(&environment.working)
                            .unwrap()
                            .as_str()
                            .into(),
                        environment.summary.id.as_str().into(),
                    ],
                )?;
                Ok(())
            })
            .unwrap();
    }

    fn set(store: &ConfigStore, who: &Actor, changes: &[(&str, Value)]) -> Result<(), RpcError> {
        edit(
            store,
            who,
            changes
                .iter()
                .map(|(path, value)| Change::Set {
                    path: SettingPath::parse(path).unwrap(),
                    value: value.clone(),
                })
                .collect(),
        )
    }

    fn edit(store: &ConfigStore, who: &Actor, changes: Vec<Change>) -> Result<(), RpcError> {
        store
            .write(
                who,
                &Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes,
                },
            )
            .map(drop)
    }

    /// A Copy of production, `feature`.
    fn copy(store: &ConfigStore, who: &Actor) -> Result<(), RpcError> {
        store
            .write(
                who,
                &crate::CreateEnvironment {
                    id: EnvironmentId::parse(uuid(9)).unwrap(),
                    project: None,
                    name: EnvironmentName::parse("feature").unwrap(),
                    region: None,
                    from: Some(EnvironmentName::parse("production").unwrap()),
                },
            )
            .map(drop)
    }

    /// An edit no rule cares about.
    fn unrelated(store: &ConfigStore, who: &Actor) -> Result<(), RpcError> {
        set(store, who, &[("redis.env.MODE", json!("fast"))])
    }

    #[test]
    fn a_sync_that_lands_a_broken_reference_stages_it() {
        let (store, who) = shop();
        copy(&store, &who).unwrap();
        let feature = EnvironmentRef {
            project: None,
            environment: Some(EnvironmentName::parse("feature").unwrap()),
        };
        let changes = [
            ("db.env.PASS", json!("pw")),
            ("redis.env.DB_PASS", json!("${{ db.PASS }}")),
        ];
        store
            .write(
                &who,
                &Edit {
                    environment: feature.clone(),
                    expect: None,
                    changes: changes
                        .iter()
                        .map(|(path, value)| Change::Set {
                            path: SettingPath::parse(path).unwrap(),
                            value: value.clone(),
                        })
                        .collect(),
                },
            )
            .unwrap();
        // Syncing the reference without the variable it names breaks production.
        let query = crate::SyncQuery {
            from: feature.clone(),
            into: EnvironmentRef::default(),
        };
        let view = store.read(&who, &query).unwrap();
        let sync = |labels: &[&str]| {
            store.write(
                &who,
                &crate::SyncChanges {
                    from: feature.clone(),
                    into: EnvironmentRef::default(),
                    rows: view
                        .rows
                        .iter()
                        .filter(|row| labels.contains(&row.at.to_string().as_str()))
                        .map(crate::SyncRow::pick)
                        .collect(),
                    values: std::collections::BTreeMap::new(),
                },
            )
        };
        sync(&["redis.env.DB_PASS"]).unwrap();
        assert_eq!(
            reported(&store, &who),
            ["redis.env.DB_PASS references db.PASS, which doesn't exist"]
        );
    }

    /// The broken references production's review lists.
    fn reported(store: &ConfigStore, who: &Actor) -> Vec<String> {
        let query = crate::DiffQuery {
            environment: EnvironmentRef::default(),
        };
        let view = store.read(who, &query).unwrap();
        view.broken.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_write_is_refused_only_for_what_it_breaks() {
        let (store, who) = shop();
        set(&store, &who, &[("db.replicas", json!(2))]).unwrap_err();
        // What production already breaks keeps it editing, and a Branch copies it.
        seed(&store, &who, |working| {
            for service in &mut working.services {
                service.config.replicas = Replicas::Count(2);
            }
        });
        unrelated(&store, &who).unwrap();
        copy(&store, &who).unwrap();
        let refused = set(&store, &who, &[("db.replicas", json!(3))]).unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::Conflict);
    }

    /// A Volume with shared writes on deploys: the Deploy hands each Server the
    /// sharing, and the Server lets its writers run side by side.
    #[test]
    fn a_volume_with_shared_writes_on_deploys() {
        let (store, who) = shop();
        store
            .write(
                &who,
                &crate::SetVolumeSharedWrites {
                    environment: EnvironmentRef::default(),
                    volume: VolumeName::parse("data").unwrap(),
                    shared_writes: true,
                },
            )
            .unwrap();
        unrelated(&store, &who).unwrap();
        store
            .write(
                &who,
                &crate::Admit::Deploy(crate::Deploy {
                    id: crate::DeploymentId::parse(uuid(10)).unwrap(),
                    environment: EnvironmentRef::default(),
                    services: Vec::new(),
                    version: None,
                    upload_services: Vec::new(),
                    upload: None,
                    accept_volume_loss: Vec::new(),
                    message: None,
                    prune: false,
                    no_prune: false,
                    versions: Vec::new(),
                    copies: Vec::new(),
                    recreate: Vec::new(),
                    rule: None,
                    at: Default::default(),
                    selected: Vec::new(),
                }),
            )
            .unwrap();
    }

    #[test]
    fn two_rows_on_a_shared_volume_are_refused_and_one_row_is_not() {
        let (store, who) = shop();
        store
            .write(
                &who,
                &crate::SetVolumeSharedWrites {
                    environment: EnvironmentRef::default(),
                    volume: VolumeName::parse("data").unwrap(),
                    shared_writes: true,
                },
            )
            .unwrap();
        let rows = |rows: Value| set(&store, &who, &[("db.replicas", rows)]);
        for two in [
            json!([
                { "region": "fsn", "count": 1 },
                { "region": "syd", "pool": "boat", "count": 1 },
            ]),
            json!([
                { "region": "fsn", "count": 1 },
                { "region": "fsn", "pool": "boat", "count": 1 },
            ]),
        ] {
            let refused = rows(two).unwrap_err();
            assert_eq!(refused.code, RpcErrorCode::Conflict);
            assert!(
                refused.message.contains("set replicas in one row"),
                "{refused:?}"
            );
        }
        rows(json!([{ "region": "fsn", "pool": "boat", "count": 2 }])).unwrap();
    }

    #[test]
    fn replicas_in_two_regions_are_two_writers_of_a_volume() {
        let (store, who) = shop();
        let counts = |counts: Value| set(&store, &who, &[("db.replicas", counts)]);
        let refused = counts(json!({ "fsn": 1, "syd": 1 })).unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::Conflict);
        assert_eq!(refused.details.get("writers"), Some(&json!(2)));
        counts(json!({ "fsn": 1 })).unwrap();
    }

    #[test]
    fn a_mount_production_already_breaks_never_blocks_a_write() {
        let (store, who) = shop();
        // As saved before mounts were checked: logs shares db's /data, and redis
        // mounts it under /sys.
        seed(&store, &who, |working| {
            let mut logs = working.volumes[0].clone();
            logs.resource_id = uuid(6);
            logs.resource_lineage_id = uuid(6);
            logs.name = "logs".into();
            working.volumes.push(logs);
            for service in &mut working.services {
                let at = if service.slug == "db" {
                    "/data/"
                } else {
                    "/sys/logs"
                };
                service.volume_attachments.push(VolumeAttachment {
                    volume_resource_id: uuid(6),
                    mount_path: at.into(),
                });
            }
        });
        unrelated(&store, &who).unwrap();
        copy(&store, &who).unwrap();
        let refused = set(&store, &who, &[("redis.mounts.data", json!("/sys/logs"))]).unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::InvalidArgument, "{refused:?}");
    }

    #[test]
    fn removing_or_unsetting_what_a_variable_references_stages_and_reports_it() {
        let (store, who) = shop();
        set(
            &store,
            &who,
            &[
                ("db.env.PASS", json!("pw")),
                ("redis.env.DB_HOST", json!("${{ db.PLOYZ_PRIVATE_DOMAIN }}")),
                ("redis.env.DB_PASS", json!("${{ db.PASS }}")),
                ("redis.env.TWICE", json!("${{ db.PASS }}-${{ db.PASS }}")),
            ],
        )
        .unwrap();
        let unset = Change::Unset {
            path: SettingPath::parse("db.env.PASS").unwrap(),
        };
        edit(&store, &who, vec![unset]).unwrap();
        set(&store, &who, &[("redis.env.X", json!("${{ db.NOPE }}"))]).unwrap();
        assert_eq!(
            reported(&store, &who),
            [
                "redis.env.DB_PASS references db.PASS, which doesn't exist",
                "redis.env.TWICE references db.PASS, which doesn't exist",
                "redis.env.X references db.NOPE, which doesn't exist",
            ]
        );
        let removed = store
            .write(
                &who,
                &RemoveService {
                    environment: EnvironmentRef::default(),
                    service: ServiceName::parse("db").unwrap(),
                },
            )
            .unwrap();
        let broken: Vec<String> = removed.broken.iter().map(ToString::to_string).collect();
        assert_eq!(
            broken,
            [
                "redis.env.DB_HOST references db, which was removed",
                "redis.env.DB_PASS references db, which was removed",
                "redis.env.TWICE references db, which was removed",
                "redis.env.X references db, which was removed",
            ]
        );
        unrelated(&store, &who).unwrap();
        copy(&store, &who).unwrap();
    }

    #[test]
    fn a_reference_cycle_is_refused_when_written() {
        let (store, who) = shop();
        let refused = set(
            &store,
            &who,
            &[
                ("redis.env.A", json!("${{ B }}")),
                ("redis.env.B", json!("${{ db.C }}")),
                ("db.env.C", json!("${{ redis.A }}")),
            ],
        )
        .unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
        assert_eq!(
            refused.message,
            "db.C, redis.A and redis.B reference each other in a cycle"
        );
        let refused = set(&store, &who, &[("redis.env.SELF", json!("${{ SELF }}"))]).unwrap_err();
        assert_eq!(refused.message, "redis.SELF references itself");

        set(&store, &who, &[("redis.env.SELF", json!("x"))]).unwrap();
        seed(&store, &who, |working| {
            let redis = working
                .services
                .iter_mut()
                .find(|service| service.slug == "redis")
                .unwrap();
            redis.variables[0].value = VariableValue::Plain {
                text: PlainText::Template(vec![ValuePart::Ref {
                    owner: ValuePartOwner::Self_,
                    key: "SELF".into(),
                }]),
                fingerprint: ValueFingerprint::parse("p1:self").unwrap(),
            };
        });
        unrelated(&store, &who).unwrap();
        copy(&store, &who).unwrap();
        // Widening the cycle is new.
        let wider = [
            ("redis.env.SELF", json!("${{ OTHER }}")),
            ("redis.env.OTHER", json!("${{ SELF }}")),
        ];
        set(&store, &who, &wider).unwrap_err();
    }
}
