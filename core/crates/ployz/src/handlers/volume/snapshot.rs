use clap::{ArgMatches, Command};
use ployz_core::{
    MachineId, MachineTarget, RpcErrorCode, VolumeCopy,
    baton::{
        ListSnapshotsRequest, RollbackVolumeRequest, SnapshotAsk, SnapshotKind,
        SnapshotVolumeRequest,
    },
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
    store::scoped(command.about(
        "Put a Volume back to one of its snapshots; its data now goes to the Server's Trash",
    ))
    .arg(positional("volume", true).help("Volume name"))
    .arg(
        value("to", None)
            .value_name("SNAPSHOT")
            .required(true)
            .help("The snapshot, as `ployz volume snapshot` prints it"),
    )
    .arg(crate::cli::yes("Roll back without asking"))
}

struct Writer {
    client: crate::connect::Client,
    id: MachineId,
    name: String,
}

pub(super) fn context(matches: &ArgMatches) -> Option<&str> {
    matches
        .try_get_one::<String>("context")
        .ok()
        .flatten()
        .map(String::as_str)
}

async fn writer(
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
}

/// `volume snapshots VOLUME`.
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
                "Put {volume} on {server} back to {snapshot}? Its data now goes to {server}'s Trash."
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
    let rolled = runtime.block_on(async {
        writer
            .client
            .call_shared::<op::RollbackVolume>(
                RollbackVolumeRequest {
                    name: docker.clone(),
                    snapshot: snapshot.clone(),
                },
                Call::once()
                    .to(&MachineTarget::from(&writer.id))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)
    })?;
    out.reply(
        &json!({ "volume": volume, "server": server, "snapshot": rolled.snapshot, "trash": rolled.trash }),
        || {
            crate::ui::stream(match rolled.trash {
                Some(id) => format!(
                    "Put {volume} back to {snapshot} on {server}. Its data from before is in {server}'s Trash as {id}."
                ),
                None => format!("Put {volume} back to {snapshot} on {server}."),
            });
        },
    )
}
