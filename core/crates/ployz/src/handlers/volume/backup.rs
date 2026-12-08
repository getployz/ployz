use clap::ArgMatches;
use ployz_core::{
    InspectRequest, MachineTarget, RpcErrorCode, SeedCopyRequest, SeedVolumeRequest, SnapshotGuid,
    VolumeCopy,
    authority::{CopyStep, CopyTerms, Signed, SignerKey, Timestamp, copy::BackupSource},
    backup::ManifestDigest,
    op,
};
use serde_json::json;

use super::restore::docker_volume;
use crate::cli::value;
use crate::cluster::{Call, Deadline, Wait};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::handlers::{Error, leaf_matches, store};

pub(super) fn restore_args() -> [clap::Arg; 2] {
    [
        value("backup", None)
            .value_name("DIGEST")
            .requires("into")
            .conflicts_with_all(["volume", "from"])
            .help("Restore this backup from the Cluster's bucket into a new Volume, Not in use, by the digest `ployz backup list` prints"),
        value("into", None)
            .value_name("NAME")
            .requires("backup")
            .help("The new Volume's name, with --backup"),
    ]
}

struct Staged {
    namespace: ployz_core::Namespace,
    source: ployz_core::DockerVolumeName,
    into: ployz_core::DockerVolumeName,
    birth: ployz_core::VolumeBirth,
}

pub(super) fn restore(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let manifest = matches
        .get_one::<String>("backup")
        .map(|digest| ManifestDigest::try_from(digest.clone()))
        .transpose()
        .map_err(|_| Error::usage("Name the backup by the digest ployz backup list prints."))?
        .ok_or_else(|| Error::usage("Name the backup with --backup."))?;
    let name = store::volume_name(matches, "into")?;
    let signer = super::snapshot::device_signer(root)?;
    let store = store::store(root)?;
    let environment = store::environment(matches)?;
    let runtime = crate::handlers::runtime()?;
    let mut client = runtime.block_on(crate::handlers::recovery::dial(
        matches,
        "ployz volume restore",
    ))?;
    let (listed, details) = runtime.block_on(async {
        let listed = crate::handlers::backup::listed(&mut client, "ployz volume restore").await?;
        let details = client
            .call::<op::Inspect>(
                InspectRequest::default(),
                Call::read().waiting(Wait::standard()),
            )
            .await?;
        Ok::<_, Error>((listed, details))
    })?;
    let (origin, backup) = listed
        .volumes
        .iter()
        .find_map(|volume| {
            let backup = volume
                .backups
                .iter()
                .find(|backup| backup.manifest == manifest)?;
            Some((volume.volume, *backup))
        })
        .ok_or_else(|| {
            Error::not_found(format!(
                "The bucket lists no backup {manifest}. See them with ployz backup list."
            ))
        })?;
    let cluster = details
        .sealing
        .and_then(ployz_core::Sealing::held_key)
        .ok_or_else(|| {
            Error::coded(
                RpcErrorCode::Unavailable,
                "This Server holds no Cluster key yet, so it can't restore a backup.",
            )
        })?;
    let staged = match pending(&store, &environment, &name, backup.snapped)? {
        Some(staged) => staged,
        None => {
            let staged = store.write(&ployz_store::RestoreBackup {
                id: ployz_store::VolumeId::parse(store::mint())?,
                environment: environment.clone(),
                name: name.clone(),
                origin,
                manifest,
                at: backup.snapped,
            })?;
            Staged {
                namespace: staged.namespace,
                source: staged.source,
                into: staged.into,
                birth: staged.birth,
            }
        }
    };
    let now = Timestamp::now();
    let terms = CopyTerms {
        cluster,
        namespace: staged.namespace,
        machine: details.id,
        source: staged.source.clone(),
        source_birth: None,
        point: SnapshotGuid::new(backup.guid),
        taken_at: Timestamp::from_millis(backup.snapped.saturating_mul(1000))
            .map_err(Error::command)?,
        into: staged.into.clone(),
        birth: staged.birth,
        backup: Some(BackupSource {
            manifest,
            record: listed.record,
        }),
        origin: Some(origin),
        operation: ployz_core::OperationId::parse(uuid::Uuid::new_v4().simple().to_string())
            .map_err(Error::command)?,
        issued_at: now,
        expires_at: now.plus(10 * 60 * 1000),
    };
    let (body, bundle) = CopyStep::drafted(&terms, SignerKey::Device(signer.public().into()))
        .map_err(Error::command)?;
    let step = Signed::proposed(
        &body,
        Signed::sign(&bundle, &signer).map_err(Error::command)?,
    )
    .map_err(Error::command)?;
    let request = SeedCopyRequest {
        seed: SeedVolumeRequest {
            name: staged.source,
            into: staged.into,
            guid: SnapshotGuid::new(backup.guid),
            r#gen: None,
        },
        step: step.clone(),
    };
    let target = MachineTarget::from(&details.id);
    runtime.block_on(async {
        loop {
            let seeded = client
                .call_shared::<op::SeedCopy>(
                    request.clone(),
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)?;
            match seeded.copy {
                Some(VolumeCopy::Root { .. }) => return Ok::<_, Error>(()),
                Some(_) => tokio::time::sleep(std::time::Duration::from_secs(2)).await,
                None => {
                    return Err(Error::coded(
                        RpcErrorCode::Unavailable,
                        format!(
                            "The Server no longer holds the restore into {name}. Restore again."
                        ),
                    ));
                }
            }
        }
    })?;
    store.write(&ployz_store::RecordRestore { environment, step })?;
    out.reply(
        &json!({ "backup": manifest, "volume": origin, "restored": name }),
        || {
            crate::ui::stream(format!(
                "Restored backup {manifest} as new volume {name}, not in use."
            ));
            crate::ui::note(format!(
                "Mount it with ployz set SERVICE.mounts.{name}=/PATH, then deploy."
            ));
        },
    )
}

fn pending(
    store: &store::Store<'_>,
    environment: &ployz_store::EnvironmentRef,
    name: &ployz_store::VolumeName,
    at: u64,
) -> Result<Option<Staged>, Error> {
    let view = store.read(&ployz_store::VolumesQuery {
        environment: environment.clone(),
    })?;
    let Some(listing) = view
        .volumes
        .into_iter()
        .find(|listing| listing.volume.name == *name)
    else {
        return Ok(None);
    };
    let Some(restore) = listing.restore else {
        return Err(Error::conflict(format!(
            "{name} is already a Volume here. Pick another name with --into."
        )));
    };
    let (Some(source), Some(birth), ployz_store::RestoreState::Pending, true) = (
        restore.source,
        restore.birth,
        restore.state,
        restore.at == at,
    ) else {
        return Err(Error::conflict(format!(
            "{name} is already a Volume here. Pick another name with --into."
        )));
    };
    let (namespace, into) = docker_volume(store, name, &listing.volume.id, &view.environment)?;
    Ok(Some(Staged {
        namespace,
        source,
        into,
        birth,
    }))
}
