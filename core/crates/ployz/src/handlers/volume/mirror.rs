use std::time::{Duration, Instant};

use clap::{ArgMatches, Command};
use ployz_core::{
    Hint, MachineName, MirrorAsk, RpcErrorCode, VolumeName,
    authority::{
        MirrorStopStep, MirrorStopTerms, Signed, Signer, SignerKey, Timestamp,
        validity::MAX_LIFETIME_MILLIS,
    },
};
use serde_json::json;

use super::super::place;
use super::located::{Environment, Reach, named};
use crate::cli::{Rerun, positional, switch, value};
use crate::handlers::shared::disk::size;
use crate::handlers::{Error, leaf_matches, runtime};
use crate::ui::{Answer, Cell, Done, Table};
use crate::volume::mirror::{Started, mirrors, places, seen_on, servers_on, start, state};

const WAIT_POLL: Duration = Duration::from_secs(5);
const WAIT_PATIENCE: Duration = Duration::from_secs(24 * 3600);

pub(in crate::handlers) fn add_command(command: Command) -> Command {
    place::scoped(command
            .about("Copy a Volume read-only onto another Server; `mirror ls` lists them, `mirror rm` deletes one")
            .args_conflicts_with_subcommands(true)
            .subcommand_negates_reqs(true),
    )
    .arg(positional("volume", true).help("Volume name"))
    .arg(
        value("to", None)
            .value_name("SERVER")
            .required(true)
            .help("The Server that gets the Mirror; it shows as VOLUME-SERVER"),
    )
    .arg(switch("wait", None).help("Wait until the Mirror holds its first copy"))
}

pub(in crate::handlers) fn remove_command(command: Command) -> Command {
    place::scoped(command.about("Delete a Volume's Mirror"))
        .arg(positional("mirror", true).value_name("VOLUME-SERVER").help(
            "The Mirror, named by its Volume and Server, like data-web-2; or the Volume, with --on",
        ))
        .arg(
            value("on", None)
                .value_name("SERVER")
                .help("The Server that holds the Mirror"),
        )
        .arg(crate::cli::yes("Delete without asking"))
}

pub(in crate::handlers) fn list_command(command: Command) -> Command {
    place::scoped(command.about("List a Volume's Mirrors and how far behind each is"))
        .arg(positional("volume", true).help("Volume name"))
}

/// A Mirror as `volume mirror rm` names it: its Volume and the Server that holds it, `VOLUME-SERVER`.
#[derive(Debug, PartialEq)]
pub(crate) struct MirrorName {
    pub(crate) volume: VolumeName,
    pub(crate) slot: MachineName,
}

impl MirrorName {
    pub(crate) fn named(
        volumes: &[VolumeName],
        mirror: &str,
        on: Option<&str>,
    ) -> Result<Self, Error> {
        let Some(server) = on else {
            return Self::resolve(volumes, mirror);
        };
        let volume = volumes
            .iter()
            .find(|volume| volume.as_str() == mirror)
            .ok_or_else(|| {
                Error::not_found(format!("No Volume {mirror} is here."))
                    .hint(Hint::valid(volumes.iter().map(ToString::to_string)))
            })?;
        let slot = MachineName::parse(server)
            .map_err(|_| Error::usage(format!("{server} isn't a Server name.")))?;
        Ok(Self {
            volume: volume.clone(),
            slot,
        })
    }

    /// Split `text` at the one Volume of `volumes` it starts with.
    pub(crate) fn resolve(volumes: &[VolumeName], text: &str) -> Result<Self, Error> {
        let mut found = volumes.iter().filter_map(|volume| {
            let server = text.strip_prefix(volume.as_str())?.strip_prefix('-')?;
            Some(Self {
                volume: volume.clone(),
                slot: MachineName::parse(server).ok()?,
            })
        });
        match (found.next(), found.next()) {
            (Some(only), None) => Ok(only),
            (Some(_), Some(_)) => Err(Error::ambiguous(format!(
                "Mirror {text} could belong to more than one Volume here; name it as VOLUME --on SERVER."
            ))),
            (None, _) => Err(Error::not_found(format!(
                "No Volume here has Mirror {text}; a Mirror is named VOLUME-SERVER, like data-web-2."
            ))
            .hint(Hint::valid(volumes.iter().map(ToString::to_string)))),
        }
    }
}

pub(in crate::handlers) fn add(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let matches = leaf_matches(root);
    let name = named(matches, "volume")?;
    let to = MachineName::parse(crate::handlers::required(matches, "to")?)
        .map_err(|_| Error::usage("Expected a Server name, as `ployz server ls` shows it"))?;
    let wait = matches.get_flag("wait");
    let (mirror, server, shown) = runtime()?.block_on(async {
        let environment = Environment::open(root, Reach::Change).await?;
        let volume = environment.volume(&name);
        let servers = servers_on(environment.client, &name, &volume.docker).await?;
        let Started {
            target,
            slot,
            mut mirror,
        } = start(&servers, &name, &volume.docker, to.as_str()).await?;
        if wait {
            let until = Instant::now() + WAIT_PATIENCE;
            while mirror.as_ref().is_none_or(|mirror| mirror.newest.is_none()) {
                if let Some(failure) = mirror.as_ref().and_then(|mirror| mirror.failure.clone()) {
                    return Err(Error::coded(
                        RpcErrorCode::Unavailable,
                        format!("The Mirror of {name} on {to} failed its first copy: {failure}"),
                    ));
                }
                if Instant::now() >= until {
                    break;
                }
                tokio::time::sleep(WAIT_POLL).await;
                mirror = mirrors(
                    servers
                        .ask(&servers.home.0, &volume.docker, MirrorAsk::List)
                        .await?,
                )
                .into_iter()
                .find(|listed| listed.to == target && listed.slot == slot);
            }
        }
        let shown = match &mirror {
            None => "Not protected yet".to_owned(),
            Some(mirror) => state(mirror, to.as_str()).0,
        };
        Ok::<_, Error>((mirror, servers.home.1, shown))
    })?;
    out.reply(
        &json!({ "volume": name, "server": to, "from": server, "mirror": mirror }),
        || {
            crate::ui::stream(format_args!(
                "{name} on {server} is mirrored onto {to}: {shown}."
            ));
            crate::ui::note("Its Server pulls a new point every 15 minutes.");
        },
    )
    .map_err(Into::into)
}

pub(in crate::handlers) fn list(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let name = named(leaf_matches(root), "volume")?;
    let places = runtime()?.block_on(async {
        let environment = Environment::open(root, Reach::Read).await?;
        let volume = environment.volume(&name);
        let rows = environment.client.runtime_rows().await?;
        Ok::<_, Error>(places(&environment.client, &rows, &name, &volume.docker).await)
    })?;
    let mut table = Table::new(
        ["MIRROR", "SERVER", "STATE", "SIZE"],
        format!("{name} has no Mirrors. It's not protected yet."),
    );
    for mirror in &places.mirrors {
        table.row([
            Cell::from(mirror.mirror.clone()),
            Cell::from(mirror.server.clone()),
            Cell::status(mirror.state.clone(), mirror.tone),
            Cell::from(mirror.size_bytes.map(size).unwrap_or_default()),
        ]);
    }
    out.reply(&json!({ "volume": name, "places": places }), || {
        crate::ui::rows(&table);
    })
    .map_err(Into::into)
}

/// Stop a Mirror, signed with this computer's Device key: a Server stops a Mirror only on a
/// person's signed yes.
pub(in crate::handlers) fn remove(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let matches = leaf_matches(root);
    let typed = crate::handlers::required(matches, "mirror")?;
    let on = matches.get_one::<String>("on").cloned();
    let signer = device_signer(root)?;
    let (volume, server, released) = runtime()?.block_on(async {
        let environment = Environment::open(root, Reach::Change).await?;
        let names: Vec<VolumeName> = (environment.volumes().await.into_iter())
            .map(|volume| volume.name)
            .collect();
        let MirrorName { volume, slot } = MirrorName::named(&names, &typed, on.as_deref())?;
        let docker = environment.volume(&volume).docker;
        let (servers, writer) = seen_on(environment.client, &docker).await?;
        let mirror = servers.mirror_on(&volume, slot.as_str())?;
        let writer = writer.map(|(writer, _)| writer);
        if !matches.get_flag("yes") {
            let only = if writer.is_none() {
                format!(" No Server writes {volume} right now, so it may be the only copy left.")
            } else {
                String::new()
            };
            crate::ui::confirm(
                &format!(
                    "Stop the Mirror of {volume} on {slot}? Its copy goes to {slot}'s Trash.{only}"
                ),
                |why| {
                    Error::coded(
                        RpcErrorCode::ConfirmationRequired,
                        format!("Removing a Mirror needs your yes, and {why}. Nothing changed."),
                    )
                    .hint(Rerun::again(root).switch("yes"))
                },
                "Nothing changed.",
            )?;
        }
        let cluster = servers.cluster.ok_or_else(|| {
            Error::coded(
                RpcErrorCode::Unavailable,
                format!("No Server named its Cluster's key, so the stop of {volume}'s Mirror can't be signed. Try again once they answer."),
            )
        })?;
        let issued_at = Timestamp::now();
        let approval = signed_stop(
            &signer,
            &MirrorStopTerms {
                cluster,
                namespace: environment.namespace.clone(),
                volume_machine: writer.unwrap_or(mirror.0),
                volume: docker.clone(),
                mirror_machine: mirror.0,
                slot: mirror.1,
                operation: ployz_core::OperationId::random(),
                issued_at,
                expires_at: issued_at.plus(MAX_LIFETIME_MILLIS),
            },
        )?;
        let released = servers
            .stop(&docker, mirror, Some(&approval), writer)
            .await?;
        Ok::<_, Error>((volume, slot, writer.map(|_| released)))
    })?;
    out.reply(
        &json!({ "volume": volume, "server": server, "released": released }),
        || {
            crate::ui::stream(format_args!(
                "Stopped the Mirror of {volume} on {server}; its copy is in {server}'s Trash."
            ));
            if released == Some(false) {
                crate::ui::note(format_args!(
                    "{volume}'s Server lets go of the points it kept for it within 15 minutes."
                ));
            }
        },
    )
    .map_err(Into::into)
}

fn device_signer(root: &ArgMatches) -> Result<Signer, Error> {
    let path = crate::device::key::path(&crate::handlers::config_path(leaf_matches(root))?);
    match crate::device::key::load(&path).map_err(Error::command)? {
        Some(secret) => Ok(Signer::from_seed(&secret)),
        None => Err(Error::coded(
            RpcErrorCode::Unauthenticated,
            "This CLI has no device key, so it can't sign the Mirror's stop. Run ployz login and approve this computer with your passkey.",
        )),
    }
}

fn signed_stop(signer: &Signer, terms: &MirrorStopTerms) -> Result<Signed<MirrorStopStep>, Error> {
    let (body, bundle) = MirrorStopStep::drafted(terms, SignerKey::Device(signer.public().into()))
        .map_err(Error::command)?;
    Signed::proposed(
        &body,
        Signed::sign(&bundle, signer).map_err(Error::command)?,
    )
    .map_err(Error::command)
}

#[cfg(test)]
#[path = "mirror_tests.rs"]
mod tests;
