//! Where each Volume's data began. The approval that first mounts a Volume mints its
//! birth, and the client posts it with the signed versions or the rule whose specs carry
//! it. The Store records it once and lowers every later spec with it. It never makes one:
//! a birth it got wrong only makes a spec no signature covers.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::authority::{Births, CopyStep, PlannedVolume, PlannedVolumes};
use ployz_core::config::{RestoredFrom, SavedEnvironmentIntent};
use ployz_core::{DockerVolumeName, MachineId, Namespace, RpcError, VolumeBirth, VolumeOrigin};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::id::{EnvironmentId, VolumeId};
use crate::storage::Tx;
use crate::{Actor, error, scope};

/// Each recorded birth of `environment`'s Volumes, by Volume ID.
pub(crate) fn born(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<BTreeMap<String, VolumeBirth>, RpcError> {
    tx.query(
        "SELECT volume_id, birth FROM config_volume_birth WHERE environment_id = ?1",
        &[environment.as_str().into()],
    )?
    .iter()
    .map(|row| Ok((row.text(0)?.to_owned(), row.json(1, "Volume birth")?)))
    .collect()
}

/// Each Volume of `intent`, by the name its specs declare it under. One is unborn when no
/// approval recorded its birth and no Server can hold its data: no Deployment fixed its
/// storage and Applied State doesn't hold it.
pub(crate) fn planned(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    intent: &SavedEnvironmentIntent,
) -> Result<PlannedVolumes, RpcError> {
    let held = Held::read(tx, environment, intent)?;
    let forgotten = forgotten_at(tx, environment)?;
    intent
        .volumes
        .iter()
        .map(|volume| {
            Ok((
                declared(&volume.resource_id)?,
                PlannedVolume {
                    name: volume.name.clone(),
                    unborn: held.unborn(&volume.resource_id),
                    moved: volume
                        .restored_from
                        .as_ref()
                        .is_some_and(|from| moves(from, forgotten)),
                },
            ))
        })
        .collect()
}

pub(crate) fn drop_ended_moves(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    intent: &mut SavedEnvironmentIntent,
) -> Result<BTreeMap<String, MachineId>, RpcError> {
    let forgotten = forgotten_at(tx, environment)?;
    let removed = crate::deployment::removed_volumes(tx, environment)?;
    let mut landed = BTreeMap::new();
    for volume in &mut intent.volumes {
        let Some(from) = &volume.restored_from else {
            continue;
        };
        let Some(moved) = from.moved else {
            continue;
        };
        if removed
            .get(&volume.resource_id)
            .is_some_and(|on| on.len() == 1 && on.contains(&moved.to))
        {
            landed.insert(volume.resource_id.clone(), moved.to);
        } else if moves(from, forgotten) {
            continue;
        }
        volume.restored_from = None;
    }
    Ok(landed)
}

fn moves(from: &RestoredFrom, forgotten: Option<i64>) -> bool {
    from.moved.is_some()
        && forgotten.is_none_or(|forgotten| i64::try_from(from.at).is_ok_and(|at| at > forgotten))
}

fn forgotten_at(tx: &mut dyn Tx, environment: &EnvironmentId) -> Result<Option<i64>, RpcError> {
    tx.query(
        "SELECT MAX(cluster_forgotten_at) FROM config_environment WHERE organization_id = \
         (SELECT organization_id FROM config_environment WHERE id = ?1)",
        &[environment.as_str().into()],
    )?
    .first()
    .map_or(Ok(None), |row| row.optional_int(0))
}

/// Record `births`, which an approval minted for Volumes of `intent` in `namespace`. A
/// birth already recorded stays, so a retry posting it again changes nothing.
///
/// # Errors
/// Returns `invalid_argument` for a birth made in another Namespace, for a Volume
/// `intent` doesn't hold, or for one whose data a Server may already hold; `conflict`
/// when another approval recorded a different birth first.
pub(crate) fn record(
    tx: &mut dyn Tx,
    (environment, namespace): (&EnvironmentId, &Namespace),
    intent: &SavedEnvironmentIntent,
    births: &Births,
) -> Result<(), RpcError> {
    if births.is_empty() {
        return Ok(());
    }
    let held = Held::read(tx, environment, intent)?;
    for (name, birth) in births {
        let volume = intent
            .volumes
            .iter()
            .find(|volume| declared(&volume.resource_id).ok().as_ref() == Some(name))
            .ok_or_else(|| {
                error::invalid(
                    format!("{name} isn't a volume this environment saved. Approve again."),
                    json!({ "volume": name }),
                )
            })?;
        if birth.namespace != *namespace {
            return Err(error::invalid(
                format!(
                    "{} began in another environment. Approve again.",
                    volume.name
                ),
                json!({ "volume": volume.name }),
            ));
        }
        match held.born.get(&volume.resource_id) {
            Some(recorded) if recorded == birth => continue,
            Some(_) => {
                return Err(error::conflict(
                    format!(
                        "Another approval already made {} a new volume. Approve again.",
                        volume.name
                    ),
                    json!({ "volume": volume.name }),
                ));
            }
            None if held.unborn(&volume.resource_id) && birth.adopts.is_some() => {
                return Err(error::invalid(
                    format!(
                        "{} holds no data yet, so this approval can't record where it began. \
                         Approve again.",
                        volume.name
                    ),
                    json!({ "volume": volume.name }),
                ));
            }
            None if !held.unborn(&volume.resource_id) && birth.adopts.is_none() => {
                return Err(error::invalid(
                    format!(
                        "{} already holds data, so this approval can't make it a new volume. \
                         Approve again.",
                        volume.name
                    ),
                    json!({ "volume": volume.name }),
                ));
            }
            None => {}
        }
        insert(tx, environment, &volume.resource_id, birth)?;
    }
    Ok(())
}

/// Record the birth each of `copies` mints for the new Volume it restores into, in
/// `namespace`. Staging a restore fixes the new Volume's storage, so here that lock is no
/// sign of data; instead the Copy must make the restore staging reviewed: the new Volume
/// restores from the Copy's source, at the Copy's point time. A birth already recorded
/// stays, so a retry posting it again changes nothing, and a Version that mounts the new
/// Volume later records the same birth.
///
/// # Errors
/// Returns `invalid_argument` for a Copy made in another Namespace, into a Volume
/// `intent` doesn't hold, one that doesn't restore from the Copy's source at its point,
/// or one whose data a Server may already hold; `conflict` when another approval recorded
/// a different birth first.
pub(crate) fn record_copies(
    tx: &mut dyn Tx,
    (environment, namespace): (&EnvironmentId, &Namespace),
    intent: &SavedEnvironmentIntent,
    copies: &[CopyStep],
) -> Result<(), RpcError> {
    if copies.is_empty() {
        return Ok(());
    }
    let mut held = Held::read(tx, environment, intent)?;
    let physical = |resource: &str| declared(resource).map(|name| namespace.volume_name(&name));
    for copy in copies {
        let volume = intent
            .volumes
            .iter()
            .find(|volume| physical(&volume.resource_id).ok().as_ref() == Some(&copy.into))
            .ok_or_else(|| {
                error::invalid(
                    format!(
                        "{} isn't a volume this environment saved. Approve again.",
                        copy.into
                    ),
                    json!({ "volume": copy.into }),
                )
            })?;
        if copy.namespace != *namespace || copy.birth.namespace != *namespace {
            return Err(error::invalid(
                format!(
                    "The copy into {} began in another environment. Approve again.",
                    volume.name
                ),
                json!({ "volume": volume.name }),
            ));
        }
        let restores = volume.restored_from.as_ref().is_some_and(|from| {
            from.trash.is_none()
                && from.at.checked_mul(1000) == Some(copy.taken_at.as_millis())
                && from.backup == copy.backup.map(|backup| backup.manifest)
                && match copy.backup {
                    Some(_) => physical(&from.volume).ok().as_ref() == Some(&copy.source),
                    None => intent.volumes.iter().any(|source| {
                        source.resource_id == from.volume
                            && physical(&source.resource_id).ok().as_ref() == Some(&copy.source)
                    }),
                }
        });
        if !restores {
            return Err(error::invalid(
                format!(
                    "The copy into {} isn't the restore this environment staged. Approve again.",
                    volume.name
                ),
                json!({ "volume": volume.name }),
            ));
        }
        match held.born.get(&volume.resource_id) {
            Some(recorded) if *recorded == copy.birth => continue,
            Some(_) => {
                return Err(error::conflict(
                    format!(
                        "Another approval already made {} a new volume. Approve again.",
                        volume.name
                    ),
                    json!({ "volume": volume.name }),
                ));
            }
            None if held.applied.contains(&volume.resource_id) => {
                return Err(error::invalid(
                    format!(
                        "{} already holds data, so this copy can't make it a new volume. \
                         Approve again.",
                        volume.name
                    ),
                    json!({ "volume": volume.name }),
                ));
            }
            None => {}
        }
        insert(tx, environment, &volume.resource_id, &copy.birth)?;
        // A second Copy into the same Volume in this Deploy replays this birth or conflicts.
        held.born
            .insert(volume.resource_id.clone(), copy.birth.clone());
    }
    Ok(())
}

/// Record `birth` for `volume`, which a Server's Trash entry became. A birth already
/// recorded stays, so a retry posting it again changes nothing.
///
/// # Errors
/// Returns `conflict` when another approval recorded a different birth first, and
/// `invalid_argument` when a Deploy already applied the Volume, so its data is no
/// Trash entry's.
pub(crate) fn record_trash(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    intent: &SavedEnvironmentIntent,
    volume: &ployz_core::config::SavedVolumeIntent,
    birth: &VolumeBirth,
) -> Result<(), RpcError> {
    let held = Held::read(tx, environment, intent)?;
    match held.born.get(&volume.resource_id) {
        Some(recorded) if recorded == birth => return Ok(()),
        Some(_) => {
            return Err(error::conflict(
                format!(
                    "Another approval already made {} a new volume. Restore again.",
                    volume.name
                ),
                json!({ "volume": volume.name }),
            ));
        }
        None if held.applied.contains(&volume.resource_id) => {
            return Err(error::invalid(
                format!(
                    "{} already holds data, so the Trash can't be restored into it.",
                    volume.name
                ),
                json!({ "volume": volume.name }),
            ));
        }
        None => {}
    }
    insert(tx, environment, &volume.resource_id, birth)
}

/// A copy of a Volume, carrying `origin`, that Cloud's restore run makes its writer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct VolumeRestored {
    pub environment: EnvironmentId,
    pub volume: VolumeId,
    pub origin: VolumeOrigin,
}

pub(crate) fn take_back_forgotten_birth(
    tx: &mut dyn Tx,
    who: &Actor,
    restored: &VolumeRestored,
) -> Result<(), RpcError> {
    let environment = scope::lock_id(tx, who, &restored.environment)?;
    let namespace = crate::deployment::namespace(tx, who, &environment.summary)?;
    let volume = restored.volume.as_str();
    let forgotten = tx
        .query(
            "SELECT birth FROM config_volume_forgotten_birth \
             WHERE environment_id = ?1 AND volume_id = ?2",
            &[environment.summary.id.as_str().into(), volume.into()],
        )?
        .iter()
        .map(|row| row.json::<VolumeBirth>(0, "Volume birth"))
        .collect::<Result<Vec<_>, _>>()?;
    let Some(birth) = forgotten.into_iter().find(|birth| {
        birth.namespace == namespace && VolumeOrigin::of(birth).ok() == Some(restored.origin)
    }) else {
        return Ok(());
    };
    tx.execute(
        "DELETE FROM config_volume_birth WHERE environment_id = ?1 AND volume_id = ?2",
        &[environment.summary.id.as_str().into(), volume.into()],
    )?;
    insert(tx, &environment.summary.id, volume, &birth)
}

fn insert(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    volume: &str,
    birth: &VolumeBirth,
) -> Result<(), RpcError> {
    let text = serde_json::to_string(birth).map_err(|_| error::corrupt("Volume birth"))?;
    tx.execute(
        "INSERT INTO config_volume_birth (environment_id, volume_id, birth) \
         VALUES (?1, ?2, ?3)",
        &[
            environment.as_str().into(),
            volume.into(),
            text.as_str().into(),
        ],
    )?;
    Ok(())
}

pub(crate) fn mint(
    namespace: &Namespace,
    name: &crate::id::VolumeName,
    first_on: MachineId,
) -> Result<VolumeBirth, RpcError> {
    use ring::rand::{SecureRandom as _, SystemRandom};
    let mut nonce = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| error::unavailable("No randomness to make a restore's birth from"))?;
    Ok(VolumeBirth {
        namespace: namespace.clone(),
        name: name.to_string(),
        made_at: ployz_core::authority::Timestamp::now(),
        nonce: ployz_core::BirthNonce::from_bytes(nonce),
        adopts: None,
        first_on: Some(first_on),
        restored: true,
    })
}

/// The name a Volume's specs declare it under.
pub(crate) fn declared(resource_id: &str) -> Result<DockerVolumeName, RpcError> {
    DockerVolumeName::for_resource(resource_id).map_err(|_| error::corrupt("Volume"))
}

/// What says a Volume's data may be on a Server, or where it began.
struct Held {
    born: BTreeMap<String, VolumeBirth>,
    locked: BTreeSet<String>,
    applied: BTreeSet<String>,
}

impl Held {
    fn read(
        tx: &mut dyn Tx,
        environment: &EnvironmentId,
        intent: &SavedEnvironmentIntent,
    ) -> Result<Self, RpcError> {
        Ok(Self {
            born: born(tx, environment)?,
            locked: crate::volume::locked_storage(tx, environment)?
                .into_keys()
                .collect(),
            applied: crate::deployment::deployed_volumes(tx, environment, intent)?,
        })
    }

    fn unborn(&self, volume: &str) -> bool {
        !self.born.contains_key(volume)
            && !self.locked.contains(volume)
            && !self.applied.contains(volume)
    }
}
