use std::time::{Duration, Instant};

use clap::{ArgMatches, Command};
use ployz_core::{
    DockerVolumeName, Hint, MachineName, Namespace, RpcErrorCode,
    authority::{
        MirrorStopStep, MirrorStopTerms, Signed, Signer, SignerKey, Timestamp,
        validity::MAX_LIFETIME_MILLIS,
    },
    baton::MirrorAsk,
};
use serde_json::json;

use super::snapshot::{context, located};
use crate::cli::{Rerun, positional};
use crate::failover::offered;
use crate::handlers::shared::disk::size;
use crate::handlers::{Error, leaf_matches, store};
use crate::ui::{Cell, Table};
pub(crate) use crate::volume::mirror::{
    Kind, Places, Servers, Started, check_pull, listed, not_ready, places, seen_on, servers_on,
    start, state, takes_over,
};
#[cfg(test)]
pub(crate) use crate::volume::mirror::{add_on, hands_to, sort, state_at};

const WAIT_POLL: Duration = Duration::from_secs(5);
const WAIT_PATIENCE: Duration = Duration::from_secs(24 * 3600);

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
                if let Some(seen) = mirror.as_ref()
                    && seen.silent.is_none()
                    && let Err(failure) = check_pull(seen)
                {
                    return Err(Error::coded(
                        RpcErrorCode::Unavailable,
                        format!(
                            "The Mirror of {volume} on {to} failed its first copy: {}",
                            failure.message
                        ),
                    ));
                }
                if Instant::now() >= until {
                    break;
                }
                tokio::time::sleep(WAIT_POLL).await;
                mirror = listed(
                    servers
                        .ask(&servers.home.0, &docker, MirrorAsk::List)
                        .await?,
                    target,
                    slot,
                );
            }
        }
        let shown = match &mirror {
            None => "Not protected yet".to_owned(),
            Some(mirror) => {
                let (shown, _, kind) = state(mirror, to.as_str());
                if kind != Kind::Live {
                    shown
                } else {
                    let offer = offered(&servers.client, target, to.to_string(), &docker).await;
                    if takes_over(offer.as_slice(), target, slot) {
                        shown
                    } else {
                        not_ready().0
                    }
                }
            }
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
