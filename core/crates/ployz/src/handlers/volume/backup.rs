use std::path::PathBuf;

use clap::ArgMatches;
use ployz_core::{
    BackupNowDone, BackupNowRequest, BirthNonce, DockerVolumeName, InspectRequest, MachineId,
    MachineTarget, RpcErrorCode, SeedCopyRequest, SeedVolumeRequest, VolumeBirth, VolumeCopy,
    VolumeOrigin,
    authority::{CopyStep, CopyTerms, Signed, SignerKey, Timestamp, copy::BackupSource},
    backup::ManifestDigest,
    op,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::cli::{positional, value};
use crate::cluster::{Call, Deadline, Wait};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::handlers::{Error, leaf_matches, store};

pub(in crate::handlers) fn now_command(command: clap::Command) -> clap::Command {
    store::scoped(command.about("Back up a Volume to the bucket now"))
        .arg(positional("volume", true).help("Volume name"))
}

pub(in crate::handlers) fn now(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    let view = store::store(root)?.read(&ployz_store::VolumeQuery {
        environment: store::environment(matches)?,
        volume: volume.clone(),
    })?;
    let origin = view.volume.origin.ok_or_else(|| {
        Error::conflict(format!(
            "{volume} isn't deployed yet, so there's nothing to back up."
        ))
    })?;
    let (_, docker) = super::snapshot::located(root)?;
    let (server, done) = crate::handlers::runtime()?.block_on(async {
        let writer = super::snapshot::writer(matches, &volume, &docker).await?;
        let done = writer
            .client
            .call_shared::<op::BackupNow>(
                BackupNowRequest { volume: origin },
                Call::once()
                    .to(&MachineTarget::from(&writer.id))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)?;
        Ok::<_, Error>((writer.name, done))
    })?;
    let words = match done {
        BackupNowDone::Started { .. } => format!("Backing up {volume} from {server}."),
        BackupNowDone::AlreadyRunning => format!("{volume} is already backing up."),
        BackupNowDone::UpToDate { .. } => {
            format!("Nothing changed in {volume} since its last backup.")
        }
    };
    out.reply(
        &json!({ "volume": volume, "server": server, "backup": done }),
        || crate::ui::stream(format_args!("{words}")),
    )
    .map_err(Into::into)
}

pub(in crate::handlers) fn restore_command(command: clap::Command) -> clap::Command {
    store::scoped(command.about("Restore a backup from the Cluster's bucket into a new Volume"))
        .arg(
            value("backup", None)
                .value_name("DIGEST")
                .required(true)
                .help("Restore this backup into a new Volume, Not in use, by the digest `ployz backup list` prints"),
        )
        .arg(
            value("into", None)
                .value_name("NAME")
                .required(true)
                .help("The new Volume's name"),
        )
}

/// What this computer minted for a restore, so every retry signs the same Volume, birth
/// and Server whatever the Store answers or which Server this CLI reaches.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Pinned {
    id: String,
    made_at: Timestamp,
    nonce: BirthNonce,
    /// The Server that seeds the copy and starts its first writer. A pin from before
    /// restores named it has none, and takes the Server this CLI reaches first.
    #[serde(default)]
    machine: Option<MachineId>,
}

fn pin_path(
    root: &ArgMatches,
    manifest: ManifestDigest,
    name: &ployz_store::VolumeName,
) -> Result<PathBuf, Error> {
    let config = crate::handlers::config_path(root)?;
    let directory = config.parent().map_or_else(PathBuf::new, PathBuf::from);
    Ok(directory
        .join("backup-restores")
        .join(format!("{manifest}-{name}.json")))
}

/// The restore pinned at `path`, or one minted to seed on `here`. The pin names its Server
/// once written, so a retry that reaches another Server still seeds the first one.
fn pinned(path: &std::path::Path, here: MachineId) -> Result<(Pinned, MachineId), Error> {
    let read = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Pinned>(&bytes).ok());
    if let Some(pin) = &read
        && let Some(machine) = pin.machine
    {
        return Ok((pin.clone(), machine));
    }
    let minted = read.map_or_else(
        || Pinned {
            id: store::mint(),
            made_at: Timestamp::now(),
            nonce: BirthNonce::from_bytes(*uuid::Uuid::new_v4().as_bytes()),
            machine: Some(here),
        },
        |legacy| Pinned {
            machine: Some(here),
            ..legacy
        },
    );
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(Error::command)?;
    }
    let bytes = serde_json::to_vec(&minted).map_err(Error::command)?;
    crate::atomic_file::replace(path, &bytes, crate::atomic_file::OWNER_ONLY)
        .map_err(|error| Error::command(std::io::Error::from(error)))?;
    Ok((minted, here))
}

struct Staged<'a> {
    namespace: &'a ployz_core::Namespace,
    into: &'a DockerVolumeName,
    source: &'a DockerVolumeName,
    birth: &'a VolumeBirth,
}

/// The Volume, source and birth this computer signs: what it minted, with the Server it
/// pinned as the first writer, refused unless the Store staged exactly those.
fn minted(
    staged: Staged<'_>,
    (pin, machine): (&Pinned, MachineId),
    name: &ployz_store::VolumeName,
    origin: VolumeOrigin,
) -> Result<(DockerVolumeName, DockerVolumeName, VolumeBirth), Error> {
    let namespace = staged.namespace;
    let into =
        namespace.volume_name(&DockerVolumeName::for_resource(&pin.id).map_err(Error::command)?);
    let source = namespace
        .volume_name(&DockerVolumeName::for_resource(&origin.to_string()).map_err(Error::command)?);
    let birth = VolumeBirth {
        namespace: namespace.clone(),
        name: name.to_string(),
        made_at: pin.made_at,
        nonce: pin.nonce,
        adopts: None,
        first_on: Some(machine),
        restored: true,
    };
    if *staged.into != into || *staged.source != source || *staged.birth != birth {
        return Err(Error::conflict(format!(
            "The Store staged {name} as another Volume than this computer asked for, so this CLI won't sign it."
        )));
    }
    Ok((into, source, birth))
}

pub(in crate::handlers) fn restore(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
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
    let mut client = runtime.block_on(crate::handlers::route::connect(
        matches,
        super::snapshot::context(matches),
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
    let taken_at =
        Timestamp::from_millis(backup.snapped.saturating_mul(1000)).map_err(Error::command)?;
    let pin = pin_path(root, manifest, &name)?;
    let (pinned, machine) = pinned(&pin, details.id)?;
    let staged = store.write(&ployz_store::RestoreBackup {
        id: ployz_store::VolumeId::parse(pinned.id.clone())?,
        environment: environment.clone(),
        name: name.clone(),
        origin,
        manifest,
        machine,
        bound: ployz_core::ProvisionedVolumeMaximumBytes::try_from(backup.bound)
            .map_err(Error::command)?,
        at: taken_at,
        made_at: pinned.made_at,
        nonce: pinned.nonce,
        replaces: None,
        reviewed: None,
    })?;
    let namespace = staged.namespace.clone();
    let (into, source, birth) = minted(
        Staged {
            namespace: &staged.namespace,
            into: &staged.into,
            source: &staged.source,
            birth: &staged.birth,
        },
        (&pinned, machine),
        &name,
        origin,
    )?;
    let born = VolumeOrigin::of(&birth).map_err(Error::command)?;
    let now = Timestamp::now();
    let terms = CopyTerms {
        cluster,
        namespace,
        machine,
        source: source.clone(),
        source_birth: None,
        point: backup.guid,
        taken_at,
        into: into.clone(),
        birth,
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
            name: source,
            into,
            guid: backup.guid,
        },
        step: step.clone(),
    };
    let target = MachineTarget::from(&machine);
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
                Some(VolumeCopy::Root {
                    origin: Some(landed),
                    ..
                }) if landed == born => return Ok::<_, Error>(()),
                Some(VolumeCopy::Root { .. }) => {
                    return Err(Error::conflict(format!(
                        "{name} on the Server is another Volume than this restore made."
                    )));
                }
                _ => tokio::time::sleep(std::time::Duration::from_secs(2)).await,
            }
        }
    })?;
    store.write(&ployz_store::RecordRestore { environment, step })?;
    let _ = std::fs::remove_file(&pin);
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
    .map_err(Into::into)
}

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;
