//! Volumes as `volume ls` and `volume inspect` show them: every Volume in Working
//! State, and every deployed one a staged removal dropped from it, each with its
//! mounts and what the next Deploy does to it. And the Volumes a full Deploy
//! removes, which callers observe the Servers for before admitting it.

use ployz_core::config::{
    ReviewLifecycleKind, SavedEnvironmentIntent, SavedVolumeIntent, VolumeKind,
};
use ployz_core::{Namespace, ProvisionedVolumeMaximumBytes, RpcError};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::Actor;
use crate::deployment::loss::{RemovedVolume, removed};
use crate::error;
use crate::id::{VolumeId, VolumeName};
use crate::review;
use crate::scope::{self, EnvironmentRef, EnvironmentSummary};
use crate::storage::Tx;
use crate::volume::{Mount, VolumeSummary, summary as volume_summary};

/// Every Volume of an Environment. They are part of one bounded document, so the
/// list comes whole.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct VolumesQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
}

/// An Environment's Volumes, by name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct VolumesView {
    /// The Environment, at the revision read.
    pub environment: EnvironmentSummary,
    /// Its Volumes, by name.
    pub volumes: Vec<VolumeListing>,
    #[serde(default)]
    pub ever_born: Vec<BornVolume>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct BornVolume {
    pub id: VolumeId,
    pub name: String,
    #[ts(type = "string")]
    pub origin: ployz_core::VolumeOrigin,
}

/// One Volume, where it is mounted, and what the next Deploy does to it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct VolumeListing {
    #[serde(flatten)]
    pub volume: VolumeSummary,
    /// The Services mounting it in Working State.
    pub mounts: Vec<Mount>,
    /// Whether a Deploy applied it, so the Servers may hold its data.
    pub deployed: bool,
    /// An admitted attempt fixes the storage choice, even if it fails.
    pub storage_locked: bool,
    /// An approval recorded where its data began, so only a Server that checks where a
    /// copy's data began may hold one. Written only when set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub born: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string")]
    pub origin: Option<ployz_core::VolumeOrigin>,
    /// The size its Servers hold, for a deployed Managed Volume: what a resize moves
    /// and a Deploy accepts at most. Absent for a Docker Volume or before the first
    /// Deploy; `storage` is Working State's, which a staged restore may set lower.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub recorded_storage: Option<ProvisionedVolumeMaximumBytes>,
    /// What the next Deploy does to it; none when it is deployed as it is.
    pub change: Option<ReviewLifecycleKind>,
    /// The point its data comes from, when a restore or a move made it. Written only
    /// when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub restore: Option<RestoreListing>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RestoreListing {
    /// The source Volume's name; none once the source is gone from Working State.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from: Option<VolumeName>,
    /// When the point was taken, in Unix seconds.
    #[ts(type = "number")]
    pub at: u64,
    /// A move's: the Deploy that starts its Service copies it, so a Deploy is never
    /// refused for it.
    pub moved: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub took_over_mounts: bool,
    pub state: RestoreState,
    /// The source Volume's physical name, which a pending restore's step names again
    /// when it is retried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string")]
    pub source: Option<ployz_core::DockerVolumeName>,
    /// The birth the source's points carry; none for data from before births.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_birth: Option<ployz_core::VolumeBirth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string")]
    pub into: Option<ployz_core::DockerVolumeName>,
    /// The birth every retry of the restore signs; none for a move's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub birth: Option<ployz_core::VolumeBirth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backup: Option<RestoredBackup>,
    /// A restore from a Server's Trash: the entry and its Server. `source` is then none,
    /// since the entry is in no Namespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub trash: Option<ployz_core::config::RestoredTrash>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RestoredBackup {
    #[ts(type = "string")]
    pub manifest: ployz_core::backup::ManifestDigest,
    #[ts(type = "string")]
    pub origin: ployz_core::VolumeOrigin,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RestoreState {
    /// No copy landed yet. A Deploy that starts a Service on it is refused, unless it is
    /// a move's.
    Pending,
    /// Its data landed, or a Deploy applied it.
    Ready,
}

/// Read one Volume by name, including a deployed one Working State dropped; the
/// Working State one wins a shared name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct VolumeQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub volume: VolumeName,
}

/// A [`VolumeQuery`]'s answer: the Volume's listing and lineage, with its
/// Environment at the revision read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct VolumeView {
    /// The Environment, at the revision read.
    pub environment: EnvironmentSummary,
    #[serde(flatten)]
    pub volume: VolumeListing,
    /// The lineage its Environment copies share.
    pub lineage: VolumeId,
}

/// The deployed Volumes a full Deploy of an Environment's Working State removes.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RemovalsQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
    /// Ask about the Deploy that removes the Environment from the Servers, which
    /// deletes every deployed Volume.
    #[serde(default)]
    pub remove: bool,
    /// Ask about redeploying this Deployment instead: what rolling back to it
    /// removes. Redeploying one that rolls nothing back reviews nothing.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub deployment: Option<crate::id::DeploymentId>,
}

/// What a full Deploy would remove from the Servers: observe these Docker Volumes
/// and pass what the Servers hold with the admission.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct RemovalsView {
    /// The Environment, at the revision read.
    pub environment: EnvironmentSummary,
    /// The Volumes it removes; empty when a Deploy deletes no data.
    pub volumes: Vec<RemovedVolume>,
}

pub(crate) fn volumes(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &VolumesQuery,
) -> Result<VolumesView, RpcError> {
    let environment = scope::environment(tx, who, &query.environment)?;
    let review = review::review(tx, &environment)?;
    let namespace = crate::deployment::kept_namespace(tx, &environment.summary)?;
    volumes_with_review(tx, &environment, &review, namespace.as_ref())
}

pub(crate) fn volumes_with_review(
    tx: &mut dyn Tx,
    environment: &scope::Environment,
    review: &review::Review,
    namespace: Option<&Namespace>,
) -> Result<VolumesView, RpcError> {
    let born = crate::volume::birth::born(tx, &environment.summary.id)?;
    let volumes = listed_with(tx, environment, review, &born, namespace)?
        .into_iter()
        .map(|(listing, _)| listing)
        .collect();
    let ever_born = born
        .into_iter()
        .map(|(id, birth)| {
            Ok(BornVolume {
                id: VolumeId::parse(id)?,
                origin: ployz_core::VolumeOrigin::of(&birth)
                    .map_err(|error| error::internal(error.to_string()))?,
                name: birth.name,
            })
        })
        .collect::<Result<_, RpcError>>()?;
    Ok(VolumesView {
        environment: environment.summary.clone(),
        volumes,
        ever_born,
    })
}

pub(crate) fn volume(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &VolumeQuery,
) -> Result<VolumeView, RpcError> {
    let environment = scope::environment(tx, who, &query.environment)?;
    // A name removed and added again lists twice; the one in Working State wins.
    let found = listed(tx, &environment)?
        .into_iter()
        .filter(|(listing, _)| listing.volume.name == query.volume)
        .min_by_key(|(listing, _)| listing.change == Some(ReviewLifecycleKind::Delete));
    let Some((listing, node)) = found else {
        return Err(environment
            .volume(&query.volume)
            .err()
            .unwrap_or_else(|| error::corrupt("Volume listing")));
    };
    Ok(VolumeView {
        environment: environment.summary,
        lineage: VolumeId::parse(node.resource_lineage_id.as_str())
            .map_err(|_| error::corrupt("Volume lineage"))?,
        volume: listing,
    })
}

pub(crate) fn removals(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &RemovalsQuery,
) -> Result<RemovalsView, RpcError> {
    if let Some(deployment) = &query.deployment {
        let stored = crate::deployment::owned(tx, who, deployment)?;
        let environment = scope::load_by_id(tx, &stored.summary.environment_id)?;
        let volumes = match crate::deployment::undone(tx, &stored.summary)?.is_empty() {
            true => Vec::new(),
            false => {
                let review = review::review(tx, &environment)?;
                crate::deployment::rollback_removed(tx, &stored, &review.head.applied)?
            }
        };
        return Ok(RemovalsView {
            environment: environment.summary,
            volumes,
        });
    }
    let environment = scope::environment(tx, who, &query.environment)?;
    let review = review::review(tx, &environment)?;
    // Removing the Environment reviews Applied State alone.
    let (held, target) = if query.remove {
        (
            review.head.applied,
            crate::scope::empty(&environment.working.environment_slug),
        )
    } else {
        (
            review::approval::deployed(&review.head),
            environment.working.clone(),
        )
    };
    let volumes = if held.volumes.is_empty() {
        Vec::new()
    } else {
        // Deployed Volumes mean a Deployment was admitted, which fixed the Namespace.
        let namespace: Namespace = crate::deployment::namespace(tx, who, &environment.summary)?;
        removed(&held, &target, &namespace)?
    };
    Ok(RemovalsView {
        environment: environment.summary,
        volumes,
    })
}

/// Working State's Volumes, then deployed ones it dropped, sorted by name.
fn listed(
    tx: &mut dyn Tx,
    environment: &scope::Environment,
) -> Result<Vec<(VolumeListing, SavedVolumeIntent)>, RpcError> {
    let review = review::review(tx, environment)?;
    let born = crate::volume::birth::born(tx, &environment.summary.id)?;
    let namespace = crate::deployment::kept_namespace(tx, &environment.summary)?;
    listed_with(tx, environment, &review, &born, namespace.as_ref())
}

fn listed_with(
    tx: &mut dyn Tx,
    environment: &scope::Environment,
    review: &review::Review,
    born: &std::collections::BTreeMap<String, ployz_core::VolumeBirth>,
    namespace: Option<&Namespace>,
) -> Result<Vec<(VolumeListing, SavedVolumeIntent)>, RpcError> {
    let locked = crate::volume::locked_storage(tx, &environment.summary.id)?;
    let physical = |resource_id: &str| {
        namespace
            .map(|namespace| {
                crate::volume::birth::declared(resource_id)
                    .map(|declared| namespace.volume_name(&declared))
            })
            .transpose()
    };
    let working = &environment.working;
    let removed = review
        .head
        .intent
        .volumes
        .iter()
        .filter(|node| {
            working
                .volumes
                .iter()
                .all(|kept| kept.resource_id != node.resource_id)
        })
        .cloned();
    let mut listed = working
        .volumes
        .iter()
        .cloned()
        .chain(removed)
        .map(|node| {
            let deployed = (review.head.applied.volumes.iter())
                .any(|applied| applied.resource_id == node.resource_id);
            let birth = born.get(&node.resource_id).or_else(|| {
                node.restored_from
                    .as_ref()
                    .and_then(|from| from.birth.as_ref())
            });
            let origin = match birth {
                Some(birth) => Some(
                    ployz_core::VolumeOrigin::of(birth)
                        .map_err(|error| error::internal(error.to_string()))?,
                ),
                None if deployed && matches!(node.storage, VolumeKind::Provisioned { .. }) => {
                    physical(&node.resource_id)?.map(|name| ployz_core::VolumeOrigin::legacy(&name))
                }
                None => None,
            };
            let listing = VolumeListing {
                volume: volume_summary(&node)?,
                storage_locked: locked.contains_key(&node.resource_id),
                born: born.contains_key(&node.resource_id),
                origin,
                recorded_storage: match locked.get(&node.resource_id) {
                    Some(VolumeKind::Provisioned { maximum_bytes }) => Some(*maximum_bytes),
                    Some(VolumeKind::Docker {}) | None => None,
                },
                mounts: mounts(working, &node.resource_id)?,
                deployed,
                change: review
                    .view
                    .changes
                    .iter()
                    .find(|change| change.node.id == node.resource_id)
                    .map(|change| change.lifecycle),
                restore: None,
            };
            let restore = node
                .restored_from
                .as_ref()
                .map(|from| {
                    Ok::<_, RpcError>(RestoreListing {
                        from: working
                            .volumes
                            .iter()
                            .filter(|_| from.trash.is_none())
                            .find(|source| source.resource_id == from.volume)
                            .and_then(|source| VolumeName::parse(&source.name).ok()),
                        at: from.at,
                        moved: from.moved.is_some(),
                        took_over_mounts: from.moved.is_some() || from.took_over_mounts,
                        state: match listing.born || listing.deployed {
                            true => RestoreState::Ready,
                            false => RestoreState::Pending,
                        },
                        source: match from.trash {
                            Some(_) => None,
                            None => physical(&from.volume)?,
                        },
                        source_birth: born
                            .get(&from.volume)
                            .filter(|_| from.trash.is_none())
                            .cloned(),
                        into: physical(&node.resource_id)?,
                        birth: from.birth.clone(),
                        backup: from
                            .backup
                            .map(|manifest| {
                                Ok::<_, RpcError>(RestoredBackup {
                                    manifest,
                                    origin: ployz_core::VolumeOrigin::parse(&from.volume)
                                        .map_err(|error| error::internal(error.to_string()))?,
                                })
                            })
                            .transpose()?,
                        trash: from.trash.as_deref().copied(),
                    })
                })
                .transpose()?;
            let listing = VolumeListing { restore, ..listing };
            Ok((listing, node))
        })
        .collect::<Result<Vec<_>, RpcError>>()?;
    listed.sort_by(|a, b| a.0.volume.name.cmp(&b.0.volume.name));
    Ok(listed)
}

fn mounts(working: &SavedEnvironmentIntent, volume: &str) -> Result<Vec<Mount>, RpcError> {
    let mut mounts = working
        .services
        .iter()
        .flat_map(|service| {
            service
                .volume_attachments
                .iter()
                .filter(|mount| mount.volume_resource_id == volume)
                .map(move |mount| {
                    Ok(Mount {
                        service: crate::scope::service_name(service)?,
                        path: mount.mount_path.clone(),
                    })
                })
        })
        .collect::<Result<Vec<_>, RpcError>>()?;
    mounts.sort_by(|a, b| a.service.cmp(&b.service));
    Ok(mounts)
}
