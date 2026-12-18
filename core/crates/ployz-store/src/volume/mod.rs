//! A Volume's lifecycle in Working State: create it, mount it into Services, detach
//! it and remove it, each staged until a Deploy. Detaching keeps the Volume and its
//! data; only removing a deployed Volume deletes data, and a Deploy of that removal
//! needs its destructive review (see `crate::removal`).

pub(crate) mod birth;
pub(crate) mod first_copy;
pub(crate) mod query;
pub(crate) mod size;

use std::collections::BTreeMap;

use ployz_core::config::{
    EnvironmentNodeType, MountKind, Mounted, RestoredFrom, RestoredTrash, SavedEnvironmentIntent,
    SavedServiceIntent, SavedVolumeIntent, VolumeAttachment, VolumeKind,
};
use ployz_core::{ContainerPath, RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::Actor;
use crate::Trusted;
use crate::error;
use crate::id::{EnvironmentId, VolumeId, VolumeName};
use crate::scope::{self, Environment, EnvironmentRef, EnvironmentSummary};
use crate::settings::{SettingPath, Target};
use crate::storage::Tx;
use crate::storage::json_text;
pub(crate) use size::{StorageRule, check_storage};

/// Create a Volume, optionally mounted into Services.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CreateVolume {
    /// The new Volume's ID, also its lineage.
    pub id: VolumeId,
    #[serde(default)]
    pub environment: EnvironmentRef,
    /// Its name, unique among the Environment's Volumes.
    pub name: VolumeName,
    /// Managed storage by default; Docker storage is an explicit opt-out.
    #[serde(default = "VolumeKind::provisioned_default")]
    pub storage: VolumeKind,
    /// Where Services mount it.
    #[serde(default)]
    pub mounts: Vec<Mount>,
    /// Let more than one container write it; off refuses a second writer. Paused:
    /// on is refused.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub shared_writes: bool,
    /// Fix its storage now, as a Deploy would. A restored Volume keeps the storage of the copy it lands on.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub storage_locked: bool,
    /// The restore point of another Volume in the Environment that its data comes
    /// from. A review then says which of the source's changes it loses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub restored_from: Option<RestoredFrom>,
}

/// Stage a stateful Service's move to another Server with its data, for the next Deploy:
/// a new Volume the move fills from the Mirror on `to`, mounted where the old one was. The
/// old Volume stays, Not in use.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct StageMove {
    /// The new Volume's ID, also its lineage.
    pub id: VolumeId,
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub service: ServiceName,
    /// The Volume it moves with; needed only when it mounts more than one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub volume: Option<VolumeName>,
    #[ts(type = "string")]
    pub to: ployz_core::MachineId,
    /// The new Volume's name; [`next_name`] of the old one when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<VolumeName>,
    /// The longest gap the move may estimate before it stops the Service; 20 s when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_downtime_secs: Option<u32>,
    /// Keep a Mirror of the new Volume on the old Server. On when unset.
    #[serde(default = "keeps_mirror")]
    #[ts(as = "Option<bool>", optional)]
    pub keep_mirror: bool,
}

const fn keeps_mirror() -> bool {
    true
}

pub const DEFAULT_MOVE_DOWNTIME_SECS: u32 = 20;

fn next_name(
    old: &str,
    made_by_ployz: bool,
    taken: impl Fn(&str) -> bool,
) -> Result<VolumeName, RpcError> {
    let numbered = |name: &str| {
        name.rsplit_once('-')
            .filter(|(head, n)| {
                !head.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
            })
            .map(|(head, _)| head.to_owned())
    };
    let mut base = old.to_owned();
    if made_by_ployz && let Some(head) = numbered(&base) {
        base = head;
    }
    loop {
        let stripped = ["-moved", "-restored"].iter().find_map(|suffix| {
            base.strip_suffix(suffix).map(str::to_owned).or_else(|| {
                numbered(&base).and_then(|head| head.strip_suffix(suffix).map(str::to_owned))
            })
        });
        match stripped {
            Some(head) if !head.is_empty() => base = head,
            _ => break,
        }
    }
    let free = std::iter::once(base.clone())
        .chain((2..).map(|n| format!("{base}-{n}")))
        .find(|name| !taken(name))
        .expect("some name is free");
    VolumeName::parse(free)
}

pub(crate) fn stage_move(
    tx: &mut dyn Tx,
    who: &Actor,
    stage: &StageMove,
    trusted: &Trusted,
) -> Result<VolumeStaged, RpcError> {
    let environment = scope::lock(tx, who, &stage.environment)?;
    let service = environment.service(&stage.service)?;
    let mounted = service
        .volume_attachments
        .iter()
        .filter_map(|mount| {
            let volume = environment
                .working
                .volumes
                .iter()
                .find(|volume| volume.resource_id == mount.volume_resource_id)?;
            Some((volume.clone(), mount.mount_path.clone()))
        })
        .filter(|(volume, _)| {
            stage
                .volume
                .as_ref()
                .is_none_or(|name| volume.name == name.as_str())
        })
        .collect::<Vec<_>>();
    let (old, path) = match mounted.as_slice() {
        [one] => one.clone(),
        [] => {
            return Err(error::not_found(
                format!(
                    "{} mounts no volume{} to move with.",
                    stage.service,
                    stage
                        .volume
                        .as_ref()
                        .map_or_else(String::new, |name| format!(" named {name}"))
                ),
                json!({ "service": stage.service }),
            ));
        }
        _ => {
            return Err(error::invalid(
                format!(
                    "{} mounts more than one volume. Name the one it moves with.",
                    stage.service
                ),
                json!({ "service": stage.service }),
            ));
        }
    };
    let taken = |name: &str| {
        environment
            .working
            .volumes
            .iter()
            .any(|volume| volume.name == name)
    };
    let name = match &stage.name {
        Some(name) => name.clone(),
        None => next_name(&old.name, old.restored_from.is_some(), taken)?,
    };
    let old_name = VolumeName::parse(old.name.clone())?;
    let at = u64::try_from(crate::storage::now()).unwrap_or(0);
    drop(environment);
    let created = create_volume(
        tx,
        who,
        &CreateVolume {
            id: stage.id.clone(),
            environment: stage.environment.clone(),
            name: name.clone(),
            storage: old.storage,
            mounts: Vec::new(),
            shared_writes: false,
            storage_locked: false,
            restored_from: Some(RestoredFrom {
                volume: old.resource_id,
                at,
                moved: Some(ployz_core::config::Moved {
                    to: stage.to,
                    max_downtime_secs: stage
                        .max_downtime_secs
                        .unwrap_or(DEFAULT_MOVE_DOWNTIME_SECS),
                    keep_mirror: stage.keep_mirror,
                }),
                birth: None,
                took_over_mounts: false,
                backup: None,
                trash: None,
            }),
        },
        trusted,
    )?;
    let mount =
        |volume: &VolumeName| SettingPath::parse(&format!("{}.mounts.{volume}", stage.service));
    let edited = crate::settings::edit::edit(
        tx,
        who,
        &crate::settings::edit::Edit {
            environment: stage.environment.clone(),
            expect: None,
            changes: vec![
                crate::settings::edit::Change::Unset {
                    path: mount(&old_name)?,
                },
                crate::settings::edit::Change::Set {
                    path: mount(&name)?,
                    value: json!(path),
                },
            ],
        },
        trusted,
    )?;
    let mut staged = created.staged;
    staged.extend(edited.staged);
    Ok(VolumeStaged {
        volume: created.volume,
        environment: edited.environment,
        staged,
    })
}

/// Stage a restore of `volume`'s point taken at `at` into a new Volume, made on the Server
/// that holds `volume` by a clone, and mounted where `volume` was unless `keep_as_new`.
/// `volume` stays, Not in use. The restore runs once its Restore step lands; a Deploy
/// naming the new Volume before then is refused.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RestoreVolume {
    /// The new Volume's ID, also its lineage.
    pub id: VolumeId,
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub volume: VolumeName,
    /// When the point was taken, in Unix seconds, as the snapshot list shows it.
    #[ts(type = "number")]
    pub at: u64,
    /// The new Volume's name; [`next_name`] of the old one when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<VolumeName>,
    /// Leave every mount on `volume`.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub keep_as_new: bool,
    /// The Server that holds the point and lands the copy: the only one whose copy starts
    /// the new Volume's first writer.
    #[ts(type = "string")]
    pub machine: ployz_core::MachineId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RestoreStaged {
    pub volume: VolumeSummary,
    pub environment: EnvironmentSummary,
    pub staged: Vec<SettingPath>,
    pub namespace: ployz_core::Namespace,
    #[ts(type = "string")]
    pub source: ployz_core::DockerVolumeName,
    /// The birth the restored Volume's points carry; none for data from before births.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_birth: Option<ployz_core::VolumeBirth>,
    #[ts(type = "string")]
    pub into: ployz_core::DockerVolumeName,
    /// The birth the restore's Copy step names, on every retry.
    pub birth: ployz_core::VolumeBirth,
    /// The origin `birth` gives the new Volume, which a confirmation that lands it names.
    pub origin: ployz_core::VolumeOrigin,
}

pub(crate) fn stage_restore(
    tx: &mut dyn Tx,
    who: &Actor,
    restore: &RestoreVolume,
    trusted: &Trusted,
) -> Result<RestoreStaged, RpcError> {
    let environment = scope::lock(tx, who, &restore.environment)?;
    let old = environment.volume(&restore.volume)?.clone();
    if old.shared_writes {
        return Err(error::invalid(
            format!(
                "{} lets more than one container write it, so it can't be restored into a new volume.",
                restore.volume
            ),
            json!({ "volume": restore.volume }),
        ));
    }
    let mounted = mounts_of(&environment, &old.resource_id);
    let name = match &restore.name {
        Some(name) => name.clone(),
        None => {
            let taken = |name: &str| {
                environment
                    .working
                    .volumes
                    .iter()
                    .any(|volume| volume.name == name)
            };
            next_name(&old.name, old.restored_from.is_some(), taken)?
        }
    };
    let summary = environment.summary.clone();
    drop(environment);
    let namespace = crate::deployment::reserve_namespace(tx, who, &summary)?;
    let source_birth = birth::born(tx, &summary.id)?.remove(&old.resource_id);
    let restore_birth = birth::mint(&namespace, &name, restore.machine)?;
    let created = create_volume(
        tx,
        who,
        &CreateVolume {
            id: restore.id.clone(),
            environment: restore.environment.clone(),
            name: name.clone(),
            storage: old.storage,
            mounts: Vec::new(),
            shared_writes: false,
            storage_locked: true,
            restored_from: Some(RestoredFrom {
                volume: old.resource_id.clone(),
                at: restore.at,
                moved: None,
                birth: Some(restore_birth.clone()),
                took_over_mounts: !restore.keep_as_new && !mounted.is_empty(),
                backup: None,
                trash: None,
            }),
        },
        trusted,
    )?;
    let mut staged = created.staged;
    let mut environment = created.environment;
    if !restore.keep_as_new && !mounted.is_empty() {
        let old_name = VolumeName::parse(old.name.clone())?;
        let edited = move_mounts(
            tx,
            who,
            &restore.environment,
            &mounted,
            (&old_name, &name),
            trusted,
        )?;
        staged.extend(edited.staged);
        environment = edited.environment;
    }
    Ok(RestoreStaged {
        into: namespace.volume_name(&birth::declared(restore.id.as_str())?),
        source: namespace.volume_name(&birth::declared(&old.resource_id)?),
        volume: created.volume,
        environment,
        staged,
        namespace,
        source_birth,
        origin: ployz_core::VolumeOrigin::of(&restore_birth)
            .map_err(|error| error::internal(error.to_string()))?,
        birth: restore_birth,
    })
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RestoreBackup {
    /// The new Volume's ID, also its lineage.
    pub id: VolumeId,
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub name: VolumeName,
    #[ts(type = "string")]
    pub origin: ployz_core::VolumeOrigin,
    #[ts(type = "string")]
    pub manifest: ployz_core::backup::ManifestDigest,
    /// The Server that seeds the copy: the only one whose copy starts the new Volume's
    /// first writer.
    #[ts(type = "string")]
    pub machine: ployz_core::MachineId,
    pub bound: ployz_core::ProvisionedVolumeMaximumBytes,
    pub at: ployz_core::authority::Timestamp,
    pub made_at: ployz_core::authority::Timestamp,
    pub nonce: ployz_core::BirthNonce,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub replaces: Option<VolumeName>,
    /// Refuse with `conflict` unless Working State is still at the revision the person
    /// chose the mounts at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reviewed: Option<crate::Revision>,
}

fn mounts_of(environment: &scope::Environment, volume: &str) -> Vec<(String, String)> {
    environment
        .working
        .services
        .iter()
        .flat_map(|service| {
            service
                .volume_attachments
                .iter()
                .filter(|mount| mount.volume_resource_id == volume)
                .map(|mount| (service.slug.clone(), mount.mount_path.clone()))
        })
        .collect()
}

fn move_mounts(
    tx: &mut dyn Tx,
    who: &Actor,
    environment: &EnvironmentRef,
    mounted: &[(String, String)],
    (from, to): (&VolumeName, &VolumeName),
    trusted: &Trusted,
) -> Result<crate::settings::edit::Edited, RpcError> {
    let mut changes = Vec::new();
    for (service, path) in mounted {
        let mount = |volume: &VolumeName| SettingPath::parse(&format!("{service}.mounts.{volume}"));
        changes.push(crate::settings::edit::Change::Unset { path: mount(from)? });
        changes.push(crate::settings::edit::Change::Set {
            path: mount(to)?,
            value: json!(path),
        });
    }
    crate::settings::edit::edit(
        tx,
        who,
        &crate::settings::edit::Edit {
            environment: environment.clone(),
            expect: None,
            changes,
        },
        trusted,
    )
}

pub(crate) fn stage_backup_restore(
    tx: &mut dyn Tx,
    who: &Actor,
    restore: &RestoreBackup,
    trusted: &Trusted,
) -> Result<RestoreStaged, RpcError> {
    let environment = scope::lock(tx, who, &restore.environment)?;
    let mounted = match (&restore.replaces, restore.reviewed) {
        (Some(old), Some(reviewed)) => {
            environment.expect(Some(reviewed))?;
            mounts_of(&environment, &environment.volume(old)?.resource_id)
        }
        (Some(_), None) => {
            return Err(error::invalid(
                "A restore that takes a volume's mounts names the revision they were chosen at.",
                json!({}),
            ));
        }
        (None, reviewed) => {
            environment.expect(reviewed)?;
            Vec::new()
        }
    };
    let summary = environment.summary.clone();
    drop(environment);
    let namespace = crate::deployment::reserve_namespace(tx, who, &summary)?;
    let restore_birth = ployz_core::VolumeBirth {
        namespace: namespace.clone(),
        name: restore.name.to_string(),
        made_at: restore.made_at,
        nonce: restore.nonce,
        adopts: None,
        first_on: Some(restore.machine),
        restored: true,
    };
    let from = restore.origin.to_string();
    let created = create_volume(
        tx,
        who,
        &CreateVolume {
            id: restore.id.clone(),
            environment: restore.environment.clone(),
            name: restore.name.clone(),
            storage: VolumeKind::Provisioned {
                maximum_bytes: restore.bound,
            },
            mounts: Vec::new(),
            shared_writes: false,
            storage_locked: true,
            restored_from: Some(RestoredFrom {
                volume: from.clone(),
                at: restore.at.as_millis() / 1000,
                moved: None,
                birth: Some(restore_birth.clone()),
                took_over_mounts: false,
                backup: Some(restore.manifest),
                trash: None,
            }),
        },
        trusted,
    )?;
    let mut staged = created.staged;
    let mut environment = created.environment;
    if let Some(old) = &restore.replaces
        && !mounted.is_empty()
    {
        let edited = move_mounts(
            tx,
            who,
            &restore.environment,
            &mounted,
            (old, &restore.name),
            trusted,
        )?;
        staged.extend(edited.staged);
        environment = edited.environment;
    }
    Ok(RestoreStaged {
        into: namespace.volume_name(&birth::declared(restore.id.as_str())?),
        source: namespace.volume_name(&birth::declared(&from)?),
        volume: created.volume,
        environment,
        staged,
        namespace,
        source_birth: None,
        origin: ployz_core::VolumeOrigin::of(&restore_birth)
            .map_err(|error| error::internal(error.to_string()))?,
        birth: restore_birth,
    })
}

/// Record a staged restore's Restore step once it landed on its Server, so a Deploy can
/// mount the new Volume.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecordRestore {
    #[serde(default)]
    pub environment: EnvironmentRef,
    #[ts(as = "ployz_core::authority::Signed<ployz_core::authority::CopyStep>")]
    pub step: ployz_core::authority::Signed<ployz_core::authority::CopyStep>,
}

pub(crate) fn record_restore(
    tx: &mut dyn Tx,
    who: &Actor,
    record: &RecordRestore,
    trusted: &Trusted,
) -> Result<VolumeStaged, RpcError> {
    let environment = scope::lock(tx, who, &record.environment)?;
    let step = ployz_core::authority::copy::open_listed(&record.step).map_err(|refusal| {
        error::invalid(
            format!("The restore isn't a step of the approval it rides in: {refusal}."),
            json!({}),
        )
    })?;
    if step.backup.is_some() {
        trusted.admit(crate::Permission::ServersOperate)?;
    }
    let namespace = crate::deployment::namespace(tx, who, &environment.summary)?;
    let node = environment
        .working
        .volumes
        .iter()
        .find(|volume| {
            birth::declared(&volume.resource_id)
                .is_ok_and(|declared| namespace.volume_name(&declared) == step.into)
        })
        .ok_or_else(|| error::not_found("The restored volume is gone.", json!({})))?;
    if let Some(staged) = node
        .restored_from
        .as_ref()
        .and_then(|from| from.birth.as_ref())
        && *staged != step.birth
    {
        return Err(error::invalid(
            "The restore's approval names another birth than the one it was staged with. Restore again.",
            json!({}),
        ));
    }
    birth::record_copies(
        tx,
        (&environment.summary.id, &namespace),
        &environment.working,
        std::slice::from_ref(&step),
    )?;
    Ok(VolumeStaged {
        volume: summary(node)?,
        environment: environment.summary.clone(),
        staged: Vec::new(),
    })
}

/// Stage a restore of a Server's Trash entry into a new Volume, Not in use. The entry may
/// be a Volume of a removed Project or Environment, so the new Volume names no source in
/// Working State: only the entry and the Server that holds it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RestoreTrash {
    /// The new Volume's ID, also its lineage.
    pub id: VolumeId,
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub name: VolumeName,
    #[ts(type = "string")]
    pub trash_id: ployz_core::TrashId,
    #[ts(type = "string")]
    pub machine: ployz_core::MachineId,
    /// What the entry was, as the Trash names it: only a label.
    pub source_name: String,
    pub bound: ployz_core::ProvisionedVolumeMaximumBytes,
    /// When the entry went to the Trash.
    pub at: ployz_core::authority::Timestamp,
    pub made_at: ployz_core::authority::Timestamp,
    pub nonce: ployz_core::BirthNonce,
}

pub(crate) fn stage_trash_restore(
    tx: &mut dyn Tx,
    who: &Actor,
    restore: &RestoreTrash,
    trusted: &Trusted,
) -> Result<RestoreStaged, RpcError> {
    // Only a person's Device approves the Server's half, so an agent's draft would stay behind.
    if trusted.agent.is_some() {
        return Err(error::forbidden(
            "A Trash restore needs a person. Do it in Ployz Cloud (or with ployz).",
            json!({}),
        ));
    }
    let environment = scope::lock(tx, who, &restore.environment)?;
    crate::removal::unless_trashed(tx, &environment)?;
    let summary = environment.summary.clone();
    drop(environment);
    let namespace = crate::deployment::reserve_namespace(tx, who, &summary)?;
    let restore_birth = ployz_core::VolumeBirth {
        namespace: namespace.clone(),
        name: restore.name.to_string(),
        made_at: restore.made_at,
        nonce: restore.nonce,
        adopts: None,
        first_on: Some(restore.machine),
        restored: true,
    };
    let created = create_volume(
        tx,
        who,
        &CreateVolume {
            id: restore.id.clone(),
            environment: restore.environment.clone(),
            name: restore.name.clone(),
            storage: VolumeKind::Provisioned {
                maximum_bytes: restore.bound,
            },
            mounts: Vec::new(),
            shared_writes: false,
            storage_locked: true,
            restored_from: Some(RestoredFrom {
                volume: restore.source_name.clone(),
                at: restore.at.as_millis() / 1000,
                moved: None,
                birth: Some(restore_birth.clone()),
                took_over_mounts: false,
                backup: None,
                trash: Some(Box::new(RestoredTrash {
                    id: restore.trash_id,
                    machine: restore.machine,
                })),
            }),
        },
        trusted,
    )?;
    let into = namespace.volume_name(&birth::declared(restore.id.as_str())?);
    Ok(RestoreStaged {
        // The entry has no name in this Namespace: the Server finds it by its ID.
        source: into.clone(),
        into,
        volume: created.volume,
        environment: created.environment,
        staged: created.staged,
        namespace,
        source_birth: None,
        origin: ployz_core::VolumeOrigin::of(&restore_birth)
            .map_err(|error| error::internal(error.to_string()))?,
        birth: restore_birth,
    })
}

/// Record a staged Trash restore once its Server moved the entry into the new Volume, so
/// a Deploy starts the Volume there, on that copy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RecordTrashRestore {
    #[serde(default)]
    pub environment: EnvironmentRef,
    #[ts(as = "ployz_core::authority::Signed<ployz_core::authority::TrashIntoApproval>")]
    pub approval: ployz_core::authority::Signed<ployz_core::authority::TrashIntoApproval>,
}

pub(crate) fn record_trash_restore(
    tx: &mut dyn Tx,
    who: &Actor,
    record: &RecordTrashRestore,
) -> Result<VolumeStaged, RpcError> {
    let environment = scope::lock(tx, who, &record.environment)?;
    crate::removal::unless_trashed(tx, &environment)?;
    let approval =
        ployz_core::authority::trash::open_into(&record.approval).map_err(|refusal| {
            error::invalid(
                format!("The Trash restore's approval doesn't open: {refusal}."),
                json!({}),
            )
        })?;
    let namespace = crate::deployment::namespace(tx, who, &environment.summary)?;
    if approval.namespace != namespace || approval.birth.namespace != namespace {
        return Err(error::invalid(
            "The Trash restore's approval is for another environment. Restore again.",
            json!({}),
        ));
    }
    let node = environment
        .working
        .volumes
        .iter()
        .find(|volume| {
            birth::declared(&volume.resource_id)
                .is_ok_and(|declared| namespace.volume_name(&declared) == approval.into)
        })
        .ok_or_else(|| error::not_found("The restored volume is gone.", json!({})))?;
    let staged = node.restored_from.as_ref().is_some_and(|from| {
        from.birth.as_ref() == Some(&approval.birth)
            && from.trash.as_deref()
                == Some(&RestoredTrash {
                    id: approval.id,
                    machine: approval.machine,
                })
    });
    if !staged {
        return Err(error::invalid(
            format!(
                "The approval doesn't restore the Trash entry {} was staged with. Restore again.",
                node.name
            ),
            json!({ "volume": node.name }),
        ));
    }
    birth::record_trash(
        tx,
        &environment.summary.id,
        &environment.working,
        node,
        &approval.birth,
    )?;
    if !first_copy::pin(
        tx,
        &environment.summary.id,
        &node.resource_id,
        approval.machine,
    )? {
        return Err(error::conflict(
            format!(
                "A Deploy already placed {} on another Server. Restore again.",
                node.name
            ),
            json!({ "volume": node.name }),
        ));
    }
    Ok(VolumeStaged {
        volume: summary(node)?,
        environment: environment.summary.clone(),
        staged: Vec::new(),
    })
}

/// One Service mounting a Volume at a path.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Mount {
    pub service: ServiceName,
    /// The absolute path in its containers.
    pub path: String,
}

/// Remove a Volume from Working State, detaching it from every Service. Its data
/// stays on the Servers until a Deploy of the removal, which asks to accept the loss.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RemoveVolume {
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub volume: VolumeName,
}

/// Rename a Volume: a staged change. Its data and mounts stay; only the name
/// paths use changes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RenameVolume {
    #[serde(default)]
    pub environment: EnvironmentRef,
    /// Its current name.
    pub volume: VolumeName,
    /// Its new name, unique among the Environment's Volumes.
    pub name: VolumeName,
}

/// Change a draft Volume's storage. A Deploy fixes its storage choice and limit; a
/// deployed Managed Volume then resizes only through `ployz volume set NAME --size N`,
/// which resizes every copy and records the size.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SetVolumeStorage {
    #[serde(default)]
    pub environment: EnvironmentRef,
    /// The draft Volume to edit, by name.
    pub volume: VolumeName,
    /// Its explicit storage choice and bound.
    pub storage: VolumeKind,
}

/// Allow or refuse more than one writer of a Volume: replicas of one Service, or
/// several Services. It changes nothing that runs, so it applies at once. Allowing
/// is paused: the Store refuses turning it on.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SetVolumeSharedWrites {
    #[serde(default)]
    pub environment: EnvironmentRef,
    pub volume: VolumeName,
    /// On is refused while shared writes are paused; off refuses while it has more
    /// than one writer.
    pub shared_writes: bool,
}

/// A Volume created or removed in Working State, staged until a Deploy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct VolumeStaged {
    pub volume: VolumeSummary,
    /// The Environment, at its revision after the change.
    pub environment: EnvironmentSummary,
    /// What waits for a Deploy: the Volume as `volumes.NAME`, and each mount it
    /// gained or lost as `SERVICE.mounts.NAME`.
    pub staged: Vec<SettingPath>,
}

/// A Volume as results name it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct VolumeSummary {
    pub id: VolumeId,
    /// Its name, which mount paths address it by.
    pub name: VolumeName,
    /// Its chosen storage, including the maximum for a Provisioned Volume.
    pub storage: VolumeKind,
    /// Whether more than one container may write it.
    #[serde(default)]
    pub shared_writes: bool,
}

pub(crate) fn create_volume(
    tx: &mut dyn Tx,
    who: &Actor,
    create: &CreateVolume,
    trusted: &Trusted,
) -> Result<VolumeStaged, RpcError> {
    // Neither a backup nor a Trash entry is a Volume of this Environment.
    let elsewhere = create
        .restored_from
        .as_ref()
        .is_some_and(|from| from.backup.is_some() || from.trash.is_some());
    if elsewhere {
        trusted.admit(crate::Permission::ServersOperate)?;
    }
    let mut environment = scope::lock(tx, who, &create.environment)?;
    if let Some(from) = &create.restored_from
        && !elsewhere
        && environment
            .working
            .volumes
            .iter()
            .all(|volume| volume.resource_id != from.volume)
    {
        return Err(error::not_found(
            "The Volume to restore from is not in this Environment.",
            json!({"restored_from": from.volume}),
        ));
    }
    crate::names::refuse_taken(
        tx,
        &environment,
        crate::names::Name::Volume(create.name.as_str()),
        None,
    )?;
    let node = SavedVolumeIntent {
        resource_id: create.id.to_string(),
        // A new Volume starts its own lineage; Branch copies keep it.
        resource_lineage_id: create.id.to_string(),
        name: create.name.to_string(),
        storage: create.storage,
        shared_writes: create.shared_writes,
        restored_from: create.restored_from.clone(),
    };
    environment.working.volumes.push(node.clone());
    let mut staged = vec![SettingPath::volume(&create.name)];
    for mount in &create.mounts {
        if attach(&mut environment, &mount.service, &create.name, &mount.path)? {
            staged.push(SettingPath::at(
                &mount.service,
                Target::Mount(create.name.clone()),
            ));
        }
    }
    for mount in &create.mounts {
        refuse_shared_path(&environment, &mount.service, &create.name)?;
    }
    scope::save_working(tx, &mut environment, trusted)?;
    scope::introduce(tx, who, &environment.summary.id, scope::Node::Volume(&node))?;
    if create.storage_locked {
        lock_storage(
            tx,
            &environment.summary.id,
            &node.resource_id,
            &node.storage,
        )?;
    }
    Ok(VolumeStaged {
        volume: summary(&node)?,
        environment: environment.summary,
        staged,
    })
}

pub(crate) fn set_shared_writes(
    tx: &mut dyn Tx,
    who: &Actor,
    set: &SetVolumeSharedWrites,
    trusted: &Trusted,
) -> Result<VolumeStaged, RpcError> {
    let mut environment = scope::lock(tx, who, &set.environment)?;
    let before = environment.working.clone();
    let volume = environment.volume_mut(&set.volume)?;
    let turned_off = volume.shared_writes && !set.shared_writes;
    volume.shared_writes = set.shared_writes;
    let id = volume.resource_id.clone();
    if environment.working != before {
        scope::save_working(tx, &mut environment, trusted)?;
    }
    // Servers learn it from the next Deploy, which would start a writer without it
    // beside the shared ones it hasn't stopped yet: they leave first, in a Deploy of
    // their own.
    if turned_off {
        let head = crate::deployment::head(tx, &environment)?;
        let running = crate::rules::replicas_writing(&head.intent, &id);
        if running > 1 {
            return Err(error::conflict(
                format!(
                    "{} still has {running} writers deployed; deploy it with one Service at 1 replica first, then turn shared writes off",
                    set.volume
                ),
                crate::followup::FollowUp::Deploy { no_prune: false }
                    .within(json!({ "volume": set.volume, "writers": running })),
            ));
        }
    }
    // It applies at once in the Store; Servers take it from the next Deploy.
    staged(environment, &set.volume, false)
}

pub(crate) fn rename_volume(
    tx: &mut dyn Tx,
    who: &Actor,
    rename: &RenameVolume,
    trusted: &Trusted,
) -> Result<VolumeStaged, RpcError> {
    let mut environment = scope::lock(tx, who, &rename.environment)?;
    let changed = rename.name != rename.volume;
    if changed {
        crate::names::refuse_taken(
            tx,
            &environment,
            crate::names::Name::Volume(rename.name.as_str()),
            None,
        )?;
        environment.volume_mut(&rename.volume)?.name = rename.name.to_string();
        scope::save_working(tx, &mut environment, trusted)?;
    }
    staged(environment, &rename.name, changed)
}

pub(crate) fn set_storage(
    tx: &mut dyn Tx,
    who: &Actor,
    set: &SetVolumeStorage,
    trusted: &Trusted,
) -> Result<VolumeStaged, RpcError> {
    let mut environment = scope::lock(tx, who, &set.environment)?;
    let volume = environment.volume_mut(&set.volume)?;
    let changed = volume.storage != set.storage;
    if changed {
        volume.storage = set.storage;
        let edited = volume.resource_id.clone();
        scope::save_working_from(
            tx,
            &mut environment,
            scope::Write {
                storage: Some(StorageRule::Edit { volume: &edited }),
                ..scope::Write::default()
            },
            trusted,
        )?;
    }
    staged(environment, &set.volume, changed)
}

/// What changing Volume `name` staged: the Volume, when anything changed.
fn staged(
    environment: Environment,
    name: &VolumeName,
    changed: bool,
) -> Result<VolumeStaged, RpcError> {
    Ok(VolumeStaged {
        volume: summary(environment.volume(name)?)?,
        environment: environment.summary,
        staged: changed
            .then(|| SettingPath::volume(name))
            .into_iter()
            .collect(),
    })
}

/// Refuse storage of `intent` that a Volume's fixed storage doesn't fit, under
/// [`StorageRule::Replay`], before a Deployment of it is admitted.
pub(crate) fn check_admitted(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    intent: &SavedEnvironmentIntent,
) -> Result<(), RpcError> {
    check_storage(tx, environment, &intent.volumes, StorageRule::Replay)
}

/// Refuse a run while a Volume one of the Services it ships mounts waits on its
/// restore: a restore made it, nothing holds its data yet, and no Copy recorded its birth.
pub(crate) fn check_restored(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    intent: &SavedEnvironmentIntent,
    ships: impl Fn(&str) -> bool,
) -> Result<(), RpcError> {
    let waiting = intent
        .volumes
        .iter()
        .filter(|volume| {
            volume
                .restored_from
                .as_ref()
                .is_some_and(|from| from.moved.is_none())
        })
        .filter(|volume| {
            intent.services.iter().any(|service| {
                ships(&service.lineage_id)
                    && service
                        .volume_attachments
                        .iter()
                        .any(|mount| mount.volume_resource_id == volume.resource_id)
            })
        })
        .collect::<Vec<_>>();
    if waiting.is_empty() {
        return Ok(());
    }
    let born = birth::born(tx, environment)?;
    let deployed = crate::deployment::deployed_volumes(tx, environment, intent)?;
    match waiting.into_iter().find(|volume| {
        !born.contains_key(&volume.resource_id) && !deployed.contains(&volume.resource_id)
    }) {
        Some(volume) => Err(error::conflict(
            format!(
                "{} hasn't been restored yet. Restore it again, or discard it.",
                volume.name
            ),
            json!({ "volume": volume.name }),
        )),
        None => Ok(()),
    }
}

/// Fix the storage of each Volume of `intent` that the Deploy Preview a run is about to
/// execute may prepare, failed, cancelled and retried runs included. A Volume no run
/// prepared holds no data on any Server, so its storage stays editable.
pub(crate) fn fix_prepared(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    intent: &SavedEnvironmentIntent,
    prepared: impl Fn(&str) -> bool,
) -> Result<(), RpcError> {
    for volume in &intent.volumes {
        if prepared(&volume.resource_id) {
            lock_storage(tx, environment, &volume.resource_id, &volume.storage)?;
        }
    }
    Ok(())
}

/// Fix `volume`'s storage at `storage`, unless it is already fixed.
fn lock_storage(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    volume: &str,
    storage: &VolumeKind,
) -> Result<(), RpcError> {
    let storage = json_text(storage);
    tx.execute(
        "INSERT INTO config_volume_storage (environment_id, volume_id, storage) \
         VALUES (?1, ?2, ?3) ON CONFLICT (environment_id, volume_id) DO NOTHING",
        &[
            environment.as_str().into(),
            volume.into(),
            storage.as_str().into(),
        ],
    )?;
    Ok(())
}

/// Each Volume's fixed storage, by Volume ID.
pub(crate) fn locked_storage(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<BTreeMap<String, VolumeKind>, RpcError> {
    tx.query(
        "SELECT volume_id, storage FROM config_volume_storage WHERE environment_id = ?1",
        &[environment.as_str().into()],
    )?
    .iter()
    .map(|row| Ok((row.text(0)?.to_owned(), row.json(1, "Volume storage")?)))
    .collect()
}

pub(crate) fn remove_volume(
    tx: &mut dyn Tx,
    who: &Actor,
    remove: &RemoveVolume,
    trusted: &Trusted,
) -> Result<VolumeStaged, RpcError> {
    let mut environment = scope::lock(tx, who, &remove.environment)?;
    let volume = summary(environment.volume(&remove.volume)?)?;
    let mut staged = vec![SettingPath::volume(&volume.name)];
    let detached = environment
        .working
        .detach_resource(EnvironmentNodeType::Volume, volume.id.as_str());
    for service in &environment.working.services {
        if detached.contains(&service.lineage_id) {
            let name = crate::scope::service_name(service)?;
            staged.push(SettingPath::at(&name, Target::Mount(volume.name.clone())));
        }
    }
    environment
        .working
        .volumes
        .retain(|node| node.resource_id != volume.id.as_str());
    scope::save_working(tx, &mut environment, trusted)?;
    Ok(VolumeStaged {
        volume,
        environment: environment.summary,
        staged,
    })
}

/// Mount Volume `volume` into `service` at `path`, replacing where it was mounted.
/// Returns whether Working State changed.
pub(crate) fn attach(
    environment: &mut Environment,
    service: &ServiceName,
    volume: &VolumeName,
    path: &str,
) -> Result<bool, RpcError> {
    let path = ContainerPath::parse(path).map_err(|_| {
        error::invalid(
            format!("{service}.mounts.{volume}: expected an absolute path without null characters"),
            json!({ "example": "/var/lib/data" }),
        )
    })?;
    let id = environment.volume(volume)?.resource_id.clone();
    let node = environment.service_mut(service)?;
    let mount = VolumeAttachment {
        volume_resource_id: id.clone(),
        mount_path: path.as_str().to_owned(),
    };
    if node.volume_attachments.contains(&mount) {
        return Ok(false);
    }
    if let Some(refused) = kernel_refusal(service.as_str(), volume.as_str(), &mount) {
        return Err(refused);
    }
    node.volume_attachments
        .retain(|mount| mount.volume_resource_id != id);
    node.volume_attachments.push(mount);
    Ok(true)
}

/// Refuse `service` mounting Volume `volume` where it already mounts another Volume
/// or a Config. Judged once a whole write is applied, so mounts that trade places
/// in one edit pass.
pub(crate) fn refuse_shared_path(
    environment: &Environment,
    service: &ServiceName,
    volume: &VolumeName,
) -> Result<(), RpcError> {
    let id = &environment.volume(volume)?.resource_id;
    let node = environment.service(service)?;
    match node
        .volume_attachments
        .iter()
        .find(|mount| &mount.volume_resource_id == id)
    {
        Some(mount) => shared_path(&environment.working, node, mount).map_or(Ok(()), Err),
        None => Ok(()),
    }
}

/// Refuse a Volume mount `after` breaks that neither `before` nor `from` already
/// broke: one under a kernel filesystem, or one where its Service mounts something
/// else. Whatever write made it, a Discard or a Sync among them. The refusal names
/// the clash from the mount `before` lacks.
pub(crate) fn refuse_new_mounts(
    before: &SavedEnvironmentIntent,
    from: Option<&SavedEnvironmentIntent>,
    after: &SavedEnvironmentIntent,
) -> Result<(), RpcError> {
    let held: Vec<Found> = std::iter::once(before)
        .chain(from)
        .flat_map(broken)
        .collect();
    let mounted: Vec<MountKey> = mounts(before).map(|(key, _)| key).collect();
    let new: Vec<Found> = broken(after)
        .into_iter()
        .filter(|found| held.iter().all(|held| held.rule != found.rule))
        .collect();
    let mounted_before = |found: &Found| mounted.contains(&found.mount);
    match new
        .iter()
        .find(|found| !mounted_before(found))
        .or(new.first())
    {
        Some(found) => Err(found.refused.clone()),
        None => Ok(()),
    }
}

/// A mount rule an intent breaks, by lineage, so an Environment and its Branch agree.
#[derive(Debug, PartialEq, Eq)]
enum Broken {
    Kernel { service: String, at: String },
    Shared { service: String, at: String },
}

/// A mount's Service and Volume, by lineage, and its container path.
type MountKey = (String, String, String);

struct Found {
    rule: Broken,
    mount: MountKey,
    refused: RpcError,
}

/// Each Volume mount of `intent` with its key and Service.
fn mounts(
    intent: &SavedEnvironmentIntent,
) -> impl Iterator<
    Item = (
        MountKey,
        (&SavedServiceIntent, &SavedVolumeIntent, &VolumeAttachment),
    ),
> {
    intent.services.iter().flat_map(move |node| {
        node.volume_attachments.iter().filter_map(move |mount| {
            let volume = intent.volume_of(mount)?;
            let key = (
                node.lineage_id.clone(),
                volume.resource_lineage_id.clone(),
                mount.container_path(),
            );
            Some((key, (node, volume, mount)))
        })
    })
}

fn broken(intent: &SavedEnvironmentIntent) -> Vec<Found> {
    let mut found = Vec::new();
    for (key, (node, volume, mount)) in mounts(intent) {
        let service = node.lineage_id.clone();
        let at = key.2.clone();
        if let Some(refused) = kernel_refusal(&node.slug, &volume.name, mount) {
            let rule = Broken::Kernel {
                service: service.clone(),
                at: at.clone(),
            };
            found.push(Found {
                rule,
                mount: key.clone(),
                refused,
            });
        }
        if let Some(refused) = shared_path(intent, node, mount) {
            let rule = Broken::Shared { service, at };
            found.push(Found {
                rule,
                mount: key,
                refused,
            });
        }
    }
    found
}

/// The refusal of `mount` on `service` when it lands under a kernel filesystem.
fn kernel_refusal(service: &str, volume: &str, mount: &VolumeAttachment) -> Option<RpcError> {
    let at = mount.container_path();
    let kernel = crate::config_item::kernel_filled(&at)?;
    Some(error::invalid(
        format!(
            "{service}.mounts.{volume}: {at} is under {kernel}, which the kernel fills, so it can't hold a Volume"
        ),
        json!({ "example": "/var/lib/data" }),
    ))
}

/// The refusal of `mount` on `node` when `node` mounts another Volume or a Config
/// where it lands in `working`.
fn shared_path(
    working: &SavedEnvironmentIntent,
    node: &SavedServiceIntent,
    mount: &VolumeAttachment,
) -> Option<RpcError> {
    let at = mount.container_path();
    let what = node
        .mounts_at(&at, Some((MountKind::Volume, &mount.volume_resource_id)))
        .find_map(|held| match held {
            Mounted::Volume(held) => working
                .volume_of(held)
                .map(|other| format!("Volume {}", other.name)),
            Mounted::Config(held) => working
                .config_of(held)
                .map(|config| format!("Config {}", config.name)),
        })?;
    let service = &node.slug;
    Some(error::conflict(
        format!("{service} already mounts {what} at {at}; pick another directory"),
        json!({ "service": service, "dir": at }),
    ))
}

/// Detach Volume `volume` from `service`; the Volume and its data stay. Returns
/// whether Working State changed.
pub(crate) fn detach(
    environment: &mut Environment,
    service: &ServiceName,
    volume: &VolumeName,
) -> Result<bool, RpcError> {
    let id = environment.volume(volume)?.resource_id.clone();
    let node = environment.service_mut(service)?;
    let before = node.volume_attachments.len();
    node.volume_attachments
        .retain(|mount| mount.volume_resource_id != id);
    Ok(node.volume_attachments.len() != before)
}

pub(crate) fn summary(node: &SavedVolumeIntent) -> Result<VolumeSummary, RpcError> {
    Ok(VolumeSummary {
        id: VolumeId::parse(node.resource_id.as_str()).map_err(|_| error::corrupt("Volume ID"))?,
        name: VolumeName::parse(node.name.as_str()).map_err(|_| error::corrupt("Volume name"))?,
        storage: node.storage,
        shared_writes: node.shared_writes,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use ployz_core::config::{Replicas, SavedEnvironmentIntent};

    use super::shared_path;
    use crate::{
        Actor, Admit, Change, ConfigStore, CreateProject, CreateService, CreateVolume, Deploy,
        DeploymentId, Edit, EnvironmentId, EnvironmentRef, Mount, OrganizationId, ProjectId,
        ProjectName, ServiceLineageId, SettingPath, Trusted, VolumeId, VolumeName,
    };

    /// A Service `web` mounting `volumes` (id, path) and `configs` (id, dir), over the
    /// Volumes `data`, `cache` and the Config `app` the document holds.
    fn web(volumes: &[(&str, &str)], configs: &[(&str, &str)]) -> SavedEnvironmentIntent {
        let id = |n: &str| format!("00000000-0000-4000-8000-0000000000{n}");
        let volume = |n: &str, name: &str| {
            json!({"resourceId": id(n), "resourceLineageId": id(&format!("1{n}")), "name": name,
                "storage": {"kind": "docker"}})
        };
        let volume_attachments: Vec<_> = volumes
            .iter()
            .map(|(n, at)| json!({"volumeResourceId": id(n), "mountPath": at}))
            .collect();
        let config_attachments: Vec<_> = configs
            .iter()
            .map(|(n, at)| json!({"configResourceId": id(n), "mountDir": at}))
            .collect();
        serde_json::from_value(json!({"version": 1, "environmentSlug": "production",
            "services": [{"id": id("02"), "lineageId": id("03"), "slug": "web",
                "config": {"version": 2, "privateDns": "web",
                    "source": {"type": "image", "version": 1, "image": "nginx",
                        "credentials": {"type": "none"}},
                    "preDeployCommand": null, "startCommand": null,
                    "healthcheck": {"type": "none"}, "restartPolicy": "unless-stopped"},
                "variables": [], "volumeAttachments": volume_attachments,
                "configAttachments": config_attachments}],
            "volumes": [volume("06", "data"), volume("07", "cache")],
            "configs": [{"resourceId": id("08"), "resourceLineageId": id("18"),
                "name": "app", "files": {}}]}))
        .unwrap()
    }

    fn refused(intent: &SavedEnvironmentIntent, mount: usize) -> Option<(String, String)> {
        let node = intent.services.first().unwrap();
        let mount = node.volume_attachments.get(mount).unwrap();
        shared_path(intent, node, mount).map(|error| (error.message, error.details.to_string()))
    }

    #[test]
    fn a_mount_shared_with_another_volume_or_a_config_is_named_by_what_it_clashes_with() {
        let clash = |what: &str| {
            Some((
                format!("web already mounts {what} at /data; pick another directory"),
                r#"{"dir":"/data","service":"web"}"#.to_owned(),
            ))
        };
        let both = web(&[("06", "/data"), ("07", "/data/")], &[("08", "/data")]);
        assert_eq!(refused(&both, 0), clash("Volume cache"));
        assert_eq!(refused(&both, 1), clash("Volume data"));

        let config = web(&[("06", "/./data")], &[("08", "/data")]);
        assert_eq!(refused(&config, 0), clash("Config app"));

        assert_eq!(
            refused(&web(&[("06", "/data")], &[("08", "/etc")]), 0),
            None
        );
        assert_eq!(refused(&web(&[("06", "/data")], &[]), 0), None);
    }

    #[test]
    fn a_mount_of_something_the_document_lacks_is_not_a_clash() {
        let ghost = web(&[("06", "/data"), ("09", "/data")], &[("08", "/data")]);
        assert_eq!(
            refused(&ghost, 0),
            Some((
                "web already mounts Config app at /data; pick another directory".to_owned(),
                r#"{"dir":"/data","service":"web"}"#.to_owned(),
            ))
        );
        let ghost = web(&[("06", "/data")], &[("19", "/data")]);
        assert_eq!(refused(&ghost, 0), None);
    }

    /// Working State saved before shared writes existed can hold two writers of a
    /// Volume without it; only the Store's own storage can write one now.
    #[test]
    fn an_environment_already_sharing_a_volume_keeps_editing_and_deploying() {
        let store =
            ConfigStore::open("sqlite::memory:", crate::SealingKey::new(b"test").unwrap()).unwrap();
        let who = Actor::system(OrganizationId::parse("org").unwrap());
        let uuid = |n: u8| format!("00000000-0000-4000-8000-00000000000{n}");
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
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(uuid(3)).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ployz_core::ServiceName::parse("db").unwrap(),
                    image: Some("postgres:17".into()),
                    template: None,
                },
            )
            .unwrap();
        store
            .write(
                &who,
                &CreateVolume {
                    id: VolumeId::parse(uuid(4)).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: VolumeName::parse("data").unwrap(),
                    storage: ployz_core::config::VolumeKind::Docker {},
                    mounts: vec![Mount {
                        service: ployz_core::ServiceName::parse("db").unwrap(),
                        path: "/data".into(),
                    }],
                    shared_writes: false,
                    storage_locked: false,
                    restored_from: None,
                },
            )
            .unwrap();
        crate::rules::tests::seed(&store, &who, |working| {
            for service in &mut working.services {
                service.config.replicas = Replicas::Count(2);
            }
        });
        let set = |path: &str, value| {
            store.write(
                &who,
                &Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes: vec![Change::Set {
                        path: SettingPath::parse(path).unwrap(),
                        value,
                    }],
                },
            )
        };
        set("db.env.MODE", json!("fast")).unwrap();
        assert_eq!(
            set("db.replicas", json!(3)).unwrap_err().code,
            ployz_core::RpcErrorCode::Conflict
        );
        store
            .write_trusted(
                &who,
                &Admit::Deploy(Deploy {
                    id: DeploymentId::parse(uuid(5)).unwrap(),
                    environment: EnvironmentRef::default(),
                    services: Vec::new(),
                    version: None,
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
                &Trusted::default(),
            )
            .unwrap();
    }
}

#[cfg(test)]
mod next_name_tests {
    use super::next_name;

    fn named(old: &str, made_by_ployz: bool, taken: &[&str]) -> String {
        next_name(old, made_by_ployz, |name| taken.contains(&name))
            .unwrap()
            .to_string()
    }

    #[test]
    fn a_volume_made_from_another_takes_its_base_name_and_the_next_free_number() {
        assert_eq!(named("pg-data", false, &["pg-data"]), "pg-data-2");
        assert_eq!(
            named("pg-data-2", true, &["pg-data", "pg-data-2"]),
            "pg-data-3"
        );
        assert_eq!(
            named(
                "pg-data-restored-moved-moved-restored-2",
                true,
                &["pg-data", "pg-data-restored-moved-moved-restored-2"]
            ),
            "pg-data-2"
        );
        assert_eq!(named("pg-data-2", true, &["pg-data-2"]), "pg-data");
        assert_eq!(named("pg-16", false, &["pg-16"]), "pg-16-2");
        assert_eq!(named("pg-16-2", true, &["pg-16", "pg-16-2"]), "pg-16-3");
    }
}
