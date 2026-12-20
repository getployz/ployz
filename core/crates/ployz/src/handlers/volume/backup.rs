use clap::ArgMatches;
use ployz_core::{BackupNowDone, BackupNowRequest, Hint, MachineTarget, op};
use serde_json::json;

use super::super::place;
use super::located::{Environment, Reach, named};
use crate::cli::{positional, value};
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::handlers::{Error, leaf_matches, runtime};
use crate::ui::{Answer, Done};

pub(in crate::handlers) fn now_command(command: clap::Command) -> clap::Command {
    place::scoped(command.about("Back up a Volume to the bucket now"))
        .arg(positional("volume", true).help("Volume name"))
}

/// Ask the Server that writes the Volume to back it up now. It answers once the upload
/// starts; `ployz backup list` shows it once it ends.
pub(in crate::handlers) fn now(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let name = named(leaf_matches(root), "volume")?;
    let (server, done) = runtime()?.block_on(async {
        let environment = Environment::open(root, Reach::Change).await?;
        let volume = environment.volume(&name);
        // A Server backs up the Volumes its running Services mount, by the origin their
        // spec gives it.
        let origin = volume
            .mounts
            .iter()
            .find_map(|mount| mount.origin)
            .ok_or_else(|| {
                Error::conflict(format!(
                    "No running service mounts {name}, so its server doesn't back it up."
                ))
                .hint(Hint::Inspect("ployz volume ls".into()))
            })?;
        let (writer, server) = environment.writer(&volume).await?;
        let done = environment
            .client
            .call_shared::<op::BackupNow>(
                BackupNowRequest { volume: origin },
                Call::once()
                    .to(&MachineTarget::from(&writer))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)?;
        Ok::<_, Error>((server, done))
    })?;
    let words = match done {
        BackupNowDone::Started { .. } => {
            format!("Backing up {name} from {server}. ployz backup list shows it once it's done.")
        }
        BackupNowDone::AlreadyRunning => {
            format!("{server} is already backing up; try again once it's done.")
        }
        BackupNowDone::UpToDate { .. } => {
            format!("Nothing changed in {name} since its last backup.")
        }
    };
    Ok(out.done(
        &json!({ "volume": name, "server": server, "backup": done }),
        words,
    )?)
}

pub(in crate::handlers) fn restore_command(command: clap::Command) -> clap::Command {
    place::scoped(command.about("Restore a backup from the Cluster's bucket into a new Volume"))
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
