use clap::{ArgMatches, Command};
use ployz_core::mirror::{ListSnapshotsRequest, SnapshotAsk, SnapshotKind, SnapshotVolumeRequest};
use ployz_core::{MachineTarget, op};
use serde_json::json;

use super::super::place;
use super::located::{Environment, Reach, named};
use crate::cli::{positional, value};
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::handlers::shared::disk::size;
use crate::handlers::{Error, leaf_matches, runtime};
use crate::ui::{Answer, Cell, Done, Table};

pub(in crate::handlers) fn command(command: Command) -> Command {
    place::scoped(
        command.about("Take a snapshot of a Volume that stays unless its Server's disk fills up"),
    )
    .arg(positional("volume", true).help("Volume name"))
}

pub(in crate::handlers) fn list_command(command: Command) -> Command {
    place::scoped(command.about("List a Volume's snapshots, newest first"))
        .arg(positional("volume", true).help("Volume name"))
}

pub(in crate::handlers) fn rollback_command(command: Command) -> Command {
    place::scoped(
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

/// Take a person's snapshot on the Server that writes the Volume. The request ID is minted
/// once, so the Server answers a resend with the snapshot it already took.
pub(in crate::handlers) fn run(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let name = named(leaf_matches(root), "volume")?;
    let request = uuid::Uuid::now_v7().simple().to_string();
    let (volume, server, taken) = runtime()?.block_on(async {
        let environment = Environment::open(root, Reach::Change).await?;
        let volume = environment.volume(&name);
        let (writer, server) = environment.writer(&volume).await?;
        let taken = environment
            .client
            .call_shared::<op::SnapshotVolume>(
                SnapshotVolumeRequest {
                    name: volume.docker.clone(),
                    ask: SnapshotAsk::Manual { request },
                    deploy_lease: None,
                },
                Call::once()
                    .to(&MachineTarget::from(&writer))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)?;
        Ok::<_, Error>((volume, server, taken))
    })?;
    let name = &volume.name;
    Ok(out.done(
        &json!({ "volume": name, "server": server, "snapshot": taken.snapshot }),
        format!("Took snapshot {} of {name} on {server}.", taken.snapshot),
    )?)
}

pub(in crate::handlers) fn list(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let name = named(leaf_matches(root), "volume")?;
    let (server, listed) = runtime()?.block_on(async {
        let environment = Environment::open(root, Reach::Read).await?;
        let volume = environment.volume(&name);
        let (writer, server) = environment.writer(&volume).await?;
        let listed = environment
            .client
            .call_shared::<op::ListSnapshots>(
                ListSnapshotsRequest {
                    name: volume.docker.clone(),
                },
                Call::once()
                    .to(&MachineTarget::from(&writer))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)?;
        Ok::<_, Error>((server, listed))
    })?;
    let now = chrono::Utc::now();
    let mut table = Table::new(
        ["SNAPSHOT", "KIND", "TAKEN", "SIZE"],
        format!("{name} has no snapshots on {server} yet."),
    );
    for snapshot in &listed.snapshots {
        let kind = match snapshot.kind {
            SnapshotKind::Hourly => "hourly",
            SnapshotKind::BeforeDeploy => "before a deploy",
            SnapshotKind::Asked => "before another service started",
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
    Ok(out.list(
        &json!({ "volume": name, "server": server, "snapshots": listed.snapshots }),
        &table,
    )?)
}
