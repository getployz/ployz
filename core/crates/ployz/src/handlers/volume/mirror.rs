use std::time::{Duration, Instant};

use clap::{ArgMatches, Command};
use ployz_core::{
    DockerVolumeName, Hint, MachineName, MirrorAsk, Namespace, RpcErrorCode,
    authority::{
        MirrorStopStep, MirrorStopTerms, Signed, Signer, SignerKey, Timestamp,
        validity::MAX_LIFETIME_MILLIS,
    },
};
use serde_json::json;

use super::snapshot::{context, located};
use crate::cli::{Rerun, positional, switch, value};
use crate::handlers::shared::disk::size;
use crate::handlers::{Error, leaf_matches, store};
use crate::ui::{Cell, Table};
pub(crate) use crate::volume::mirror::{
    Kind, Places, Servers, Started, mirrors, places, seen_on, servers_on, start, state,
};
#[cfg(test)]
pub(crate) use crate::volume::mirror::{add_on, sort, state_at};

const WAIT_POLL: Duration = Duration::from_secs(5);
const WAIT_PATIENCE: Duration = Duration::from_secs(24 * 3600);

pub(in crate::handlers) fn add_command(command: Command) -> Command {
    store::scoped(command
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
    store::scoped(command.about("Delete a Volume's Mirror"))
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

/// `ployz volume mirror VOLUME --to SERVER`.
pub(in crate::handlers) fn add_verb(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let to = MachineName::parse(crate::handlers::required(leaf_matches(root), "to")?)
        .map_err(|_| Error::usage("Expected a Server name, as `ployz server ls` shows it"))?;
    add(root, out, &to)
}

/// `ployz volume mirror rm VOLUME-SERVER`.
pub(in crate::handlers) fn remove_verb(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let mirror = crate::handlers::required(matches, "mirror")?;
    let listed = store::store(root)?.read(&ployz_store::VolumesQuery {
        environment: store::environment(matches)?,
    })?;
    let names: Vec<ployz_store::VolumeName> = listed
        .volumes
        .iter()
        .map(|listing| listing.volume.name.clone())
        .collect();
    let MirrorName { volume, slot } = MirrorName::named(
        &names,
        &mirror,
        matches.get_one::<String>("on").map(String::as_str),
    )?;
    remove(root, out, &volume, &slot)
}

/// A Mirror as `volume mirror rm` names it: its Volume and the Server that holds it, `VOLUME-SERVER`.
#[derive(Debug, PartialEq)]
pub(crate) struct MirrorName {
    pub(crate) volume: ployz_store::VolumeName,
    pub(crate) slot: MachineName,
}

impl MirrorName {
    pub(crate) fn named(
        volumes: &[ployz_store::VolumeName],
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
    pub(crate) fn resolve(volumes: &[ployz_store::VolumeName], text: &str) -> Result<Self, Error> {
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

impl std::fmt::Display for MirrorName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}", self.volume, self.slot)
    }
}

pub(in crate::handlers) fn list_command(command: Command) -> Command {
    store::scoped(command.about("List a Volume's Mirrors and how far behind each is"))
        .arg(positional("volume", true).help("Volume name"))
}

async fn servers(
    matches: &ArgMatches,
    volume: &ployz_store::VolumeName,
    docker: &DockerVolumeName,
) -> Result<Servers, Error> {
    let client = crate::handlers::route::connect(matches, context(matches)).await?;
    servers_on(client, volume, docker).await
}

pub(super) fn add(
    root: &ArgMatches,
    out: crate::ui::Answer,
    to: &MachineName,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (volume, docker) = located(root)?;
    let wait = matches.get_flag("wait");
    let runtime = crate::handlers::runtime()?;
    let (mirror, server, shown) = runtime.block_on(async {
        let servers = servers(matches, &volume, &docker).await?;
        let Started {
            target,
            slot,
            mut mirror,
        } = start(&servers, &volume, &docker, to.as_str()).await?;
        if wait {
            let until = Instant::now() + WAIT_PATIENCE;
            while mirror.as_ref().is_none_or(|mirror| mirror.newest.is_none()) {
                if let Some(failure) = mirror.as_ref().and_then(|mirror| mirror.failure.clone()) {
                    return Err(Error::coded(
                        RpcErrorCode::Unavailable,
                        format!("The Mirror of {volume} on {to} failed its first copy: {failure}"),
                    ));
                }
                if Instant::now() >= until {
                    break;
                }
                tokio::time::sleep(WAIT_POLL).await;
                mirror = mirrors(
                    servers
                        .ask(&servers.home.0, &docker, MirrorAsk::List)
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
        &json!({ "volume": volume, "server": to, "from": server, "mirror": mirror }),
        || {
            crate::ui::stream(format_args!(
                "{volume} on {server} is mirrored onto {to}: {shown}."
            ));
            crate::ui::note("Its Server pulls a new point every 15 minutes.");
        },
    )
    .map_err(Into::into)
}

async fn remove_signed(
    client: crate::connect::Client,
    volume: &ployz_store::VolumeName,
    (namespace, docker): (&Namespace, &DockerVolumeName),
    server: &str,
    signer: &Signer,
    confirm: Option<&str>,
) -> Result<Option<bool>, Error> {
    let (servers, writer) = seen_on(client, docker).await?;
    let mirror = servers.mirror_on(volume, server)?;
    let writer = writer.map(|(writer, _)| writer);
    if writer.is_none() && confirm != Some(volume.as_str()) {
        return Err(Error::coded(
            RpcErrorCode::ConfirmationRequired,
            format!(
                "No Server holds {volume}'s writer right now, so the copy on {server} may be the only one left. Remove it anyway with --confirm {volume}. Nothing changed."
            ),
        ));
    }
    let cluster = servers.cluster.ok_or_else(|| {
        Error::coded(
            RpcErrorCode::Unavailable,
            format!("No Server named its Cluster's key, so the stop of {volume}'s Mirror can't be signed. Try again once they answer."),
        )
    })?;
    let issued_at = Timestamp::now();
    let approval = signed_stop(
        signer,
        &MirrorStopTerms {
            cluster,
            namespace: namespace.clone(),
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
        .stop(docker, mirror, Some(&approval), writer)
        .await?;
    Ok(writer.map(|_| released))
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

pub(in crate::handlers) fn pull_now(
    places: &Places,
    matches: &ArgMatches,
    volume: &ployz_store::VolumeName,
) -> Vec<Hint> {
    if !places.pulls() {
        return Vec::new();
    }
    places
        .mirrors
        .iter()
        .filter(|placed| placed.kind == Kind::NotReady)
        .map(|placed| {
            Hint::Next(
                Rerun::then(
                    matches,
                    &[
                        "volume",
                        "mirror",
                        "--to",
                        &placed.server,
                        "--",
                        volume.as_str(),
                    ],
                )
                .carrying(matches, &["project", "env"])
                .line(),
            )
        })
        .collect()
}

pub(in crate::handlers) fn list(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (volume, docker) = located(root)?;
    let places = crate::handlers::runtime()?.block_on(async {
        let client = crate::handlers::route::connect(matches, context(matches)).await?;
        let rows = client.runtime_rows().await?;
        Ok::<_, Error>(places(&client, &rows, &volume, (&docker, None)).await)
    })?;
    let mut table = Table::new(
        ["MIRROR", "SERVER", "STATE", "SIZE"],
        format!("{volume} has no Mirrors. It's not protected yet."),
    );
    for mirror in &places.mirrors {
        table.row([
            Cell::from(mirror.mirror.clone()),
            Cell::from(mirror.server.clone()),
            Cell::status(mirror.shown(), mirror.tone),
            Cell::from(mirror.size_bytes.map(size).unwrap_or_default()),
        ]);
    }
    let next = pull_now(&places, root, &volume);
    out.reply(&json!({ "volume": volume, "places": places }), || {
        crate::ui::rows(&table);
        for next in &next {
            crate::ui::hint(next);
        }
    })
    .map_err(Into::into)
}

pub(super) fn remove(
    root: &ArgMatches,
    out: crate::ui::Answer,
    volume: &ployz_store::VolumeName,
    server: &MachineName,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (namespace, docker) = located_named(root, volume)?;
    if !matches.get_flag("yes") {
        crate::ui::confirm(
            &format!("Stop the Mirror of {volume} on {server}? Its copy goes to {server}'s Trash."),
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
    let signer = match crate::device::key::load(&crate::device::key::path(
        &crate::handlers::config_path(root)?,
    ))? {
        Some(secret) => Signer::from_seed(&secret),
        None => {
            return Err(Error::coded(
                RpcErrorCode::Unauthenticated,
                "This CLI has no device key, so it can't sign the Mirror's stop. Run ployz login and approve this computer with your passkey.",
            ));
        }
    };
    let runtime = crate::handlers::runtime()?;
    let released = runtime.block_on(async {
        let client = crate::handlers::route::connect(matches, context(matches)).await?;
        remove_signed(
            client,
            volume,
            (&namespace, &docker),
            server.as_str(),
            &signer,
            matches.get_one::<String>("confirm").map(String::as_str),
        )
        .await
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

fn located_named(
    root: &ArgMatches,
    volume: &ployz_store::VolumeName,
) -> Result<(Namespace, DockerVolumeName), Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let view = store.read(&ployz_store::VolumeQuery {
        environment: store::environment(matches)?,
        volume: volume.clone(),
    })?;
    super::restore::docker_volume(&store, volume, &view.volume.volume.id, &view.environment)
}

pub(in crate::handlers) fn placed(
    root: &ArgMatches,
    volumes: &[(ployz_store::VolumeName, DockerVolumeName)],
) -> Result<Vec<Places>, String> {
    if volumes.is_empty() {
        return Ok(Vec::new());
    }
    let matches = leaf_matches(root);
    let runtime = crate::handlers::runtime().map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let client = crate::handlers::route::connect(matches, context(matches))
            .await
            .map_err(|error| error.to_string())?;
        let rows = client
            .runtime_rows()
            .await
            .map_err(|error| error.to_string())?;
        let mut all = Vec::new();
        for (volume, docker) in volumes {
            all.push(places(&client, &rows, volume, (docker, None)).await);
        }
        Ok(all)
    })
}

#[cfg(test)]
#[path = "mirror_tests.rs"]
mod tests;
