use clap::{ArgMatches, Command};
use ployz_core::{
    MachineId, MachineTarget, RpcErrorCode, VolumeCopy,
    baton::{ListSnapshotsRequest, SnapshotAsk, SnapshotKind, SnapshotVolumeRequest},
    op,
};
use ployz_store::VolumeQuery;
use serde_json::json;

use super::restore::{copies, docker_volume};
use crate::cli::{Rerun, positional, value};
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::handlers::shared::disk::size;
use crate::handlers::{Error, leaf_matches, store};
use crate::ui::{Cell, Table};

pub(in crate::handlers) fn command(command: Command) -> Command {
    store::scoped(command.about("Take a snapshot of a Volume that Ployz keeps until you delete it"))
        .arg(positional("volume", true).help("Volume name"))
}

pub(in crate::handlers) fn list_command(command: Command) -> Command {
    store::scoped(command.about("List a Volume's snapshots, newest first"))
        .arg(positional("volume", true).help("Volume name"))
}

pub(in crate::handlers) fn rollback_command(command: Command) -> Command {
    store::scoped(
        command.about(
            "Restore a Volume to one of its snapshots as a new Volume, mounted in its place",
        ),
    )
    .arg(positional("volume", true).help("Volume name"))
    .arg(
        value("to", None)
            .value_name("SNAPSHOT")
            .required(true)
            .help("The snapshot, as `ployz volume snapshot` prints it"),
    )
    .arg(crate::cli::yes("Roll back without asking"))
}

pub(super) struct Writer {
    pub(super) client: crate::connect::Client,
    pub(super) id: MachineId,
    pub(super) name: String,
}

pub(in crate::handlers) fn context(matches: &ArgMatches) -> Option<&str> {
    matches
        .try_get_one::<String>("context")
        .ok()
        .flatten()
        .map(String::as_str)
}

pub(super) async fn writer(
    matches: &ArgMatches,
    volume: &ployz_store::VolumeName,
    docker: &ployz_core::DockerVolumeName,
) -> Result<Writer, Error> {
    let client = crate::handlers::route::connect(matches, context(matches)).await?;
    let rows = client.runtime_rows().await?;
    let seen = copies(&client, &rows, docker, false)
        .await
        .into_iter()
        .find(|seen| {
            matches!(
                seen.copy,
                Ok(Some(VolumeCopy::Root {
                    readonly: false,
                    ..
                }))
            )
        })
        .ok_or_else(|| {
            Error::not_found(format!(
                "No Server holds {volume}'s writer right now, so nothing can take or roll back its snapshots."
            ))
        })?;
    Ok(Writer {
        client,
        id: seen.id,
        name: seen.name,
    })
}

pub(super) fn located(
    root: &ArgMatches,
) -> Result<(ployz_store::VolumeName, ployz_core::DockerVolumeName), Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    let store = store::store(root)?;
    let view = store.read(&VolumeQuery {
        environment: store::environment(matches)?,
        volume: volume.clone(),
    })?;
    let (_, docker) = docker_volume(&store, &volume, &view.volume.volume.id, &view.environment)?;
    Ok((volume, docker))
}

pub(in crate::handlers) fn run(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (volume, docker) = located(root)?;
    let request = uuid::Uuid::now_v7().simple().to_string();
    let (server, taken) = crate::handlers::runtime()?.block_on(async {
        let writer = writer(matches, &volume, &docker).await?;
        let taken = writer
            .client
            .call_shared::<op::SnapshotVolume>(
                SnapshotVolumeRequest {
                    name: docker.clone(),
                    ask: SnapshotAsk::Manual { request },
                },
                Call::once()
                    .to(&MachineTarget::from(&writer.id))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)?;
        Ok::<_, Error>((writer.name, taken))
    })?;
    out.reply(
        &json!({ "volume": volume, "server": server, "snapshot": taken.snapshot }),
        || {
            crate::ui::stream(format_args!(
                "Took snapshot {} of {volume} on {server}.",
                taken.snapshot
            ));
        },
    )
    .map_err(Into::into)
}

pub(in crate::handlers) fn list(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (volume, docker) = located(root)?;
    let (server, listed) = crate::handlers::runtime()?.block_on(async {
        let writer = writer(matches, &volume, &docker).await?;
        let listed = writer
            .client
            .call_shared::<op::ListSnapshots>(
                ListSnapshotsRequest {
                    name: docker.clone(),
                },
                Call::once()
                    .to(&MachineTarget::from(&writer.id))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)?;
        Ok::<_, Error>((writer.name, listed))
    })?;
    let now = chrono::Utc::now();
    let mut table = Table::new(
        ["SNAPSHOT", "KIND", "TAKEN", "SIZE"],
        format!("{volume} has no snapshots on {server} yet."),
    );
    for snapshot in &listed.snapshots {
        let kind = match snapshot.kind {
            SnapshotKind::Hourly => "hourly",
            SnapshotKind::BeforeDeploy => "before a deploy",
            SnapshotKind::Asked => "asked by its service",
            SnapshotKind::Manual => "yours",
        };
        let taken = chrono::DateTime::from_timestamp(snapshot.created_unix_seconds, 0)
            .map_or_else(String::new, |at| crate::ui::ago(at, now));
        table.row([
            Cell::from(snapshot.snapshot.clone()),
            Cell::from(kind),
            Cell::from(taken),
            Cell::from(size(snapshot.used_bytes)),
        ]);
    }
    out.list(
        &json!({ "volume": volume, "server": server, "snapshots": listed.snapshots }),
        &table,
    )
    .map_err(Into::into)
}

pub(in crate::handlers) fn rollback(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (volume, docker) = located(root)?;
    let snapshot = matches
        .get_one::<String>("to")
        .cloned()
        .ok_or_else(|| Error::usage("name the snapshot with --to"))?;
    let runtime = crate::handlers::runtime()?;
    let writer = runtime.block_on(writer(matches, &volume, &docker))?;
    let server = writer.name.clone();
    if !matches.get_flag("yes") {
        crate::ui::confirm(
            &format!(
                "Restore {volume} on {server} to {snapshot} as a new volume, and mount it in its place? {volume} stays, not in use."
            ),
            |why| {
                Error::coded(
                    RpcErrorCode::ConfirmationRequired,
                    format!("Rolling back {volume} needs your yes, and {why}. Nothing changed."),
                )
                .hint(Rerun::again(root).switch("yes"))
            },
            "Nothing changed.",
        )?;
    }
    let signer = device_signer(root)?;
    let store = store::store(root)?;
    let environment = store::environment(matches)?;
    let (point, cluster) = runtime.block_on(async {
        let listed = writer
            .client
            .call_shared::<op::ListSnapshots>(
                ListSnapshotsRequest {
                    name: docker.clone(),
                },
                Call::once()
                    .to(&MachineTarget::from(&writer.id))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)?;
        let point = listed
            .snapshots
            .into_iter()
            .find(|listed| listed.snapshot == snapshot)
            .ok_or_else(|| {
                Error::not_found(format!(
                    "{volume} has no snapshot {snapshot} on {server}. See them with ployz volume snapshots {volume}."
                ))
            })?;
        let details = writer
            .client
            .call_shared::<op::Inspect>(
                ployz_core::InspectRequest::default(),
                Call::once().to(&MachineTarget::from(&writer.id)),
            )
            .await
            .map_err(crate::connect::rpc_error)?;
        let cluster = details
            .sealing
            .and_then(ployz_core::Sealing::held_key)
            .ok_or_else(|| {
                Error::coded(
                    RpcErrorCode::Unavailable,
                    format!("{server} holds no Cluster key yet, so it can't restore {volume}."),
                )
            })?;
        Ok::<_, Error>((point, cluster))
    })?;
    let at = u64::try_from(point.created_unix_seconds).unwrap_or(0);
    let staged = match pending_restore(&store, &environment, &volume, at)? {
        Some(pending) => pending,
        None => {
            let staged = store.write(&ployz_store::RestoreVolume {
                id: ployz_store::VolumeId::parse(store::mint())?,
                environment: environment.clone(),
                volume: volume.clone(),
                at,
                name: None,
                keep_as_new: false,
                machine: writer.id,
            })?;
            Restoring {
                name: staged.volume.name,
                namespace: staged.namespace,
                source: staged.source,
                source_birth: staged.source_birth,
                into: staged.into,
                birth: staged.birth,
            }
        }
    };
    let step = restore_step(&signer, cluster, &staged, (writer.id, point.guid, at))?;
    let request = ployz_core::SeedCopyRequest {
        seed: ployz_core::SeedVolumeRequest {
            name: staged.source.clone(),
            into: staged.into.clone(),
            guid: point.guid,
            r#gen: None,
        },
        step: step.clone(),
    };
    runtime.block_on(send_until_landed(&writer, &request, &volume))?;
    let copied = step.open().map_err(Error::command)?;
    store.write(&ployz_store::RecordRestore {
        environment: environment.clone(),
        step,
    })?;
    let listed = store.read(&ployz_store::VolumesQuery { environment })?;
    let into = listed.volumes.iter().find(|listing| {
        ployz_core::DockerVolumeName::for_resource(listing.volume.id.as_str())
            .is_ok_and(|declared| copied.namespace.volume_name(&declared) == copied.into)
    });
    if let Some((listing, mount)) =
        into.and_then(|listing| Some((listing, listing.mounts.first()?)))
        && let Ok(origin) = ployz_core::VolumeOrigin::of(&copied.birth)
    {
        crate::handlers::key::repoint(
            matches,
            &[crate::handlers::key::Replaced {
                service: mount.service.clone(),
                from: crate::handlers::key::lineage(
                    &listed.volumes,
                    &mount.service,
                    ployz_core::authority::GrantVolume {
                        origin: copied.origin,
                        name: copied.source,
                    },
                ),
                to: ployz_core::authority::GrantVolume {
                    origin,
                    name: copied.into,
                },
                from_name: volume.to_string(),
                to_name: listing.volume.name.to_string(),
            }],
        );
    }
    let restored = staged.name;
    out.reply(
        &json!({ "volume": volume, "server": server, "snapshot": snapshot, "restored": restored }),
        || {
            crate::ui::stream(format!(
                "Restored {volume} to {snapshot} on {server} as new volume {restored}, mounted in its place. {volume} stays, not in use."
            ));
            crate::ui::note("Deploy to start on the restored data.");
        },
    ).map_err(Into::into)
}

async fn send_until_landed(
    writer: &Writer,
    request: &ployz_core::SeedCopyRequest,
    volume: &ployz_store::VolumeName,
) -> Result<(), Error> {
    let server = &writer.name;
    loop {
        let seeded = writer
            .client
            .call_shared::<op::SeedCopy>(
                request.clone(),
                Call::once()
                    .to(&MachineTarget::from(&writer.id))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)?;
        match seeded.copy {
            Some(VolumeCopy::Root { .. }) => return Ok(()),
            Some(_) => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
            None => {
                return Err(Error::coded(
                    RpcErrorCode::Unavailable,
                    format!("{server} no longer holds the copy of {volume}. Roll back again."),
                ));
            }
        }
    }
}

pub(super) struct Restoring {
    pub(super) name: ployz_store::VolumeName,
    namespace: ployz_core::Namespace,
    source: ployz_core::DockerVolumeName,
    source_birth: Option<ployz_core::VolumeBirth>,
    pub(super) into: ployz_core::DockerVolumeName,
    pub(super) birth: ployz_core::VolumeBirth,
}

fn pending_restore(
    store: &store::Store<'_>,
    environment: &ployz_store::EnvironmentRef,
    volume: &ployz_store::VolumeName,
    at: u64,
) -> Result<Option<Restoring>, Error> {
    let view = store.read(&ployz_store::VolumesQuery {
        environment: environment.clone(),
    })?;
    let pending = view.volumes.into_iter().find_map(|listing| {
        let restore = listing.restore?;
        let retry = restore.state == ployz_store::RestoreState::Pending
            && !restore.moved
            && restore.at == at
            && restore.from.as_ref() == Some(volume);
        let (source, into, birth) = (restore.source?, restore.into?, restore.birth?);
        retry.then_some((listing.volume, source, restore.source_birth, into, birth))
    });
    let Some((restored, source, source_birth, into, birth)) = pending else {
        return Ok(None);
    };
    let (namespace, _) = docker_volume(store, &restored.name, &restored.id, &view.environment)?;
    Ok(Some(Restoring {
        name: restored.name,
        namespace,
        source,
        source_birth,
        into,
        birth,
    }))
}

pub(super) fn device_signer(root: &ArgMatches) -> Result<ployz_core::authority::Signer, Error> {
    let key = crate::device::key::path(&crate::handlers::config_path(root)?);
    match crate::device::key::load(&key)? {
        Some(secret) => Ok(ployz_core::authority::Signer::from_seed(&secret)),
        None => Err(Error::coded(
            RpcErrorCode::Unauthenticated,
            "This CLI has no device key, so it can't sign a restore. Run ployz login \
             and approve this computer with your passkey.",
        )),
    }
}

fn restore_step(
    signer: &ployz_core::authority::Signer,
    cluster: ployz_core::SealingPublicKey,
    staged: &Restoring,
    (machine, guid, at): (MachineId, ployz_core::SnapshotGuid, u64),
) -> Result<ployz_core::authority::Signed<ployz_core::authority::CopyStep>, Error> {
    use ployz_core::authority::{CopyStep, CopyTerms, Signed, SignerKey, Timestamp};
    let now = Timestamp::now();
    if staged.birth.namespace != staged.namespace || staged.birth.name != staged.name.as_str() {
        return Err(Error::coded(
            RpcErrorCode::Conflict,
            format!(
                "The restore staged as {} names another volume's birth, so this CLI won't sign it.",
                staged.name
            ),
        ));
    }
    // The copy lands on `machine`, so only a restored birth starting there may start its
    // writer, and only on that copy.
    if !staged.birth.restored || staged.birth.first_on != Some(machine) {
        return Err(Error::coded(
            RpcErrorCode::Conflict,
            format!(
                "The restore staged as {} would start on another Server than the one holding the snapshot, so this CLI won't sign it. Remove {} with ployz volume rm and roll back again.",
                staged.name, staged.name
            ),
        ));
    }
    let terms = CopyTerms {
        cluster,
        namespace: staged.namespace.clone(),
        machine,
        source: staged.source.clone(),
        source_birth: staged.source_birth.clone(),
        point: guid,
        taken_at: Timestamp::from_millis(at.saturating_mul(1000)).map_err(Error::command)?,
        into: staged.into.clone(),
        birth: staged.birth.clone(),
        backup: None,
        origin: None,
        operation: ployz_core::OperationId::parse(uuid::Uuid::new_v4().simple().to_string())
            .map_err(Error::command)?,
        issued_at: now,
        expires_at: now.plus(10 * 60 * 1000),
    };
    let (body, bundle) = CopyStep::drafted(&terms, SignerKey::Device(signer.public().into()))
        .map_err(Error::command)?;
    Signed::proposed(
        &body,
        Signed::sign(&bundle, signer).map_err(Error::command)?,
    )
    .map_err(Error::command)
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod tests;
