use std::collections::BTreeSet;

use clap::ArgMatches;
use ployz_core::authority::{BackupEdit, NamedOrigin};
use ployz_core::{BackupNowDone, BackupNowRequest, Hint, MachineTarget, VolumeName, op};
use serde_json::json;

use super::super::{backup, joined, place};
use super::located::{Environment, Reach, named, parsed};
use crate::cli::positional;
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::handlers::{Error, leaf_matches, runtime};
use crate::ui::{self, Answer, Done};

pub(in crate::handlers) fn now_command(command: clap::Command) -> clap::Command {
    place::scoped(command.about("Back up a Volume to its bucket now"))
        .arg(positional("volume", true).help("Volume name"))
}

pub(in crate::handlers) fn add(
    root: &ArgMatches,
    typed: &[String],
    out: Answer,
) -> Result<Done, Error> {
    backup::person_only()?;
    let names = volumes(typed)?;
    let signer = backup::device_signer(root)?;
    let bucket = leaf_matches(root).get_one::<String>("bucket");
    let (bucket, label, changed) = runtime()?.block_on(async {
        let (mut environment, listed) =
            Environment::open_with_backups(root, "ployz backup add").await?;
        let volumes = (names.iter())
            .map(|name| backs_up(&environment, name))
            .collect::<Result<_, _>>()?;
        let bucket = backup::picked(&listed, bucket.map(String::as_str))?;
        let edit = BackupEdit::Volumes {
            volumes,
            bucket: Some(bucket.clone()),
        };
        let changed = backup::change(&mut environment.client, &signer, &listed, edit).await?;
        Ok::<_, Error>((bucket.clone(), backup::label(&listed, &bucket), changed))
    })?;
    let said = joined(&names.iter().collect::<Vec<_>>());
    let done = out.done(
        &json!({ "volumes": names, "bucket": bucket, "generation": changed.generation }),
        format!("Backing up {said} to {label}. The first backup starts within the hour."),
    )?;
    if let Some(first) = names.first() {
        ui::hint(&Hint::Next(format!("ployz backup now {first}")));
    }
    Ok(done)
}

pub(in crate::handlers) fn remove(
    root: &ArgMatches,
    typed: &[String],
    out: Answer,
) -> Result<Done, Error> {
    backup::person_only()?;
    let names = volumes(typed)?;
    let signer = backup::device_signer(root)?;
    let changed = runtime()?.block_on(async {
        let (mut environment, listed) =
            Environment::open_with_backups(root, "ployz backup rm").await?;
        let mut volumes = Vec::new();
        for name in &names {
            let of: Vec<NamedOrigin> = (listed.backed_up.iter())
                .map(|backed_up| &backed_up.of)
                .filter(|of| of.namespace == environment.namespace && of.name == name.as_str())
                .cloned()
                .collect();
            if of.is_empty() {
                return Err(Error::not_found(format!(
                    "{name} in {} has no backup to remove.",
                    environment.namespace
                ))
                .hint(Hint::Inspect("ployz volume ls".into())));
            }
            volumes.extend(of);
        }
        let edit = BackupEdit::Volumes {
            volumes,
            bucket: None,
        };
        backup::change(&mut environment.client, &signer, &listed, edit).await
    })?;
    let said = joined(&names.iter().collect::<Vec<_>>());
    Ok(out.done(
        &json!({ "volumes": names, "bucket": null, "generation": changed.generation }),
        format!(
            "{said} won't be backed up any more. Existing backups can be restored until their kept-until date."
        ),
    )?)
}

fn volumes(typed: &[String]) -> Result<BTreeSet<VolumeName>, Error> {
    typed.iter().map(|typed| parsed(typed)).collect()
}

fn backs_up(environment: &Environment, name: &VolumeName) -> Result<NamedOrigin, Error> {
    let volume = environment.volume(name);
    let refused =
        |why: String| Err(Error::conflict(why).hint(Hint::Inspect("ployz volume ls".into())));
    let Some(mount) = volume.mounts.first() else {
        return refused(format!(
            "No running Service mounts {name} in {}, so no Server backs it up.",
            environment.namespace
        ));
    };
    if volume.mounts.iter().any(|mount| mount.global) {
        return refused(format!(
            "{} runs on every Server with its own {name}, so it can't be backed up.",
            mount.service
        ));
    }
    match (mount.maximum_bytes, mount.origin) {
        (Some(_), Some(origin)) => Ok(NamedOrigin {
            volume: origin,
            namespace: environment.namespace.clone(),
            name: name.to_string(),
        }),
        (None, _) | (_, None) => refused(format!(
            "{name} is a Docker volume, which Ployz doesn't back up."
        )),
    }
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
                    "No running Service mounts {name}, so no Server backs it up."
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
            format!("{server} is already running a backup. Try again once it's done.")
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
