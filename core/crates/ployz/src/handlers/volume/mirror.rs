//! `ployz volume mirror` on a Cluster with no Cloud: the Server that will hold the Mirror
//! makes its slot, then the Volume's own Server takes a point and has it pulled, again
//! every 15 minutes. `mirror ls` asks the Volume's Server, whose holds are its Mirrors, and
//! `mirror rm` stops the slot on the Mirror's Server, then has the Volume's Server let go.

use std::time::{Duration, Instant};

use chrono::Utc;
use clap::{ArgMatches, Command};
use ployz_core::{
    DockerVolumeName, MachineId, MachineName, MachineTarget, RpcErrorCode, VolumeCopy,
    baton::{MirrorAsk, MirrorVolumeRequest, VolumeMirror, VolumeMirrors},
    op,
};
use serde_json::json;

use super::restore::{Seen, copies};
use super::snapshot::{context, located};
use crate::cli::{Rerun, positional};
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::handlers::shared::disk::size;
use crate::handlers::{Error, leaf_matches, store};
use crate::ui::{Cell, Table, Tone};

const WAIT_POLL: Duration = Duration::from_secs(5);
const WAIT_PATIENCE: Duration = Duration::from_secs(24 * 3600);

pub(in crate::handlers) fn list_command(command: Command) -> Command {
    store::scoped(command.about("List a Volume's Mirrors and how far behind each is"))
        .arg(positional("volume", true).help("Volume name"))
}

/// Every Server's copy of the Volume, the Server that writes it, and the client.
struct Servers {
    client: crate::connect::Client,
    seen: Vec<Seen>,
    home: (MachineId, String),
}

impl Servers {
    fn named(&self, name: &MachineName) -> Result<&Seen, Error> {
        self.seen
            .iter()
            .find(|seen| seen.name == name.as_str())
            .ok_or_else(|| Error::not_found(format!("No Server named {name} is in this Cluster.")))
    }

    fn name(&self, id: &MachineId) -> String {
        self.seen
            .iter()
            .find(|seen| seen.id == *id)
            .map_or_else(|| id.to_string(), |seen| seen.name.clone())
    }

    async fn ask(
        &self,
        on: &MachineId,
        docker: &DockerVolumeName,
        ask: MirrorAsk,
    ) -> Result<VolumeMirrors, Error> {
        Ok(self
            .client
            .call_shared::<op::MirrorVolume>(
                MirrorVolumeRequest {
                    name: docker.clone(),
                    ask,
                },
                Call::once()
                    .to(&MachineTarget::from(on))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(crate::connect::rpc_error)?)
    }
}

async fn servers(
    matches: &ArgMatches,
    volume: &ployz_store::VolumeName,
    docker: &DockerVolumeName,
) -> Result<Servers, Error> {
    let client = crate::handlers::route::connect(matches, context(matches)).await?;
    let rows = client.runtime_rows().await?;
    let seen = copies(&client, &rows, docker, false).await;
    let home = seen
        .iter()
        .find(|seen| {
            matches!(
                seen.copy,
                Ok(Some(VolumeCopy::Root {
                    readonly: false,
                    ..
                }))
            )
        })
        .map(|seen| (seen.id, seen.name.clone()))
        .ok_or_else(|| {
            Error::not_found(format!(
                "No Server holds {volume}'s writer right now, so nothing can mirror it."
            ))
        })?;
    Ok(Servers { client, seen, home })
}

fn mirrors(answer: VolumeMirrors) -> Vec<VolumeMirror> {
    match answer {
        VolumeMirrors::Mirrors { mirrors } => mirrors,
        VolumeMirrors::Started { .. } | VolumeMirrors::Stopped => Vec::new(),
    }
}

/// How a Mirror stands, in a person's words.
fn state(mirror: &VolumeMirror, server: &str) -> (String, Tone) {
    if let Some(why) = &mirror.silent {
        return (format!("Not answering: {why}"), Tone::Bad);
    }
    if let Some(copying) = &mirror.copying {
        let of = copying
            .total
            .map_or_else(String::new, |total| format!(" of {}", size(total)));
        return (format!("Copying {}{of}", size(copying.sent)), Tone::Change);
    }
    if let Some(failure) = &mirror.failure {
        let no_room = ["space", "quota", "room"]
            .iter()
            .any(|word| failure.contains(word));
        return if no_room {
            (format!("Lagging: no room on {server}"), Tone::Bad)
        } else {
            (format!("Lagging: {failure}"), Tone::Bad)
        };
    }
    match &mirror.newest {
        Some(newest) => {
            let minutes = (Utc::now().timestamp() - newest.created_unix_seconds).max(0) / 60;
            (format!("Live · {minutes} min old"), Tone::Good)
        }
        None => ("Not protected yet".to_owned(), Tone::Change),
    }
}

/// `volume mirror VOLUME --to SERVER` without Cloud.
pub(super) fn add(
    root: &ArgMatches,
    out: crate::ui::Answer,
    to: &MachineName,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (volume, docker) = located(root)?;
    let wait = matches.get_flag("wait");
    let request = uuid::Uuid::now_v7().simple().to_string();
    let runtime = crate::handlers::runtime()?;
    let (mirror, server) = runtime.block_on(async {
        let servers = servers(matches, &volume, &docker).await?;
        let target = servers.named(to)?.id;
        if target == servers.home.0 {
            return Err(Error::usage(format!(
                "{to} writes {volume}, so it can't also hold its Mirror; name another Server."
            )));
        }
        let slot = match servers
            .ask(
                &target,
                &docker,
                MirrorAsk::Start {
                    home: servers.home.0,
                    request,
                },
            )
            .await?
        {
            VolumeMirrors::Started { slot } => slot,
            VolumeMirrors::Stopped | VolumeMirrors::Mirrors { .. } => {
                return Err(Error::coded(
                    RpcErrorCode::Conflict,
                    format!("{to} stopped this Mirror of {volume} already; run the command again."),
                ));
            }
        };
        let mut mirror = mirrors(
            servers
                .ask(
                    &servers.home.0,
                    &docker,
                    MirrorAsk::Pull { to: target, slot },
                )
                .await?,
        )
        .into_iter()
        .next();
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
        Ok::<_, Error>((mirror, servers.home.1))
    })?;
    let shown = mirror.as_ref().map_or_else(
        || "Not protected yet".to_owned(),
        |mirror| state(mirror, to.as_str()).0,
    );
    out.reply(
        &json!({ "volume": volume, "server": to, "from": server, "mirror": mirror }),
        || {
            crate::ui::stream(format_args!(
                "{volume} on {server} is mirrored onto {to}: {shown}."
            ));
            crate::ui::note("Its Server pulls a new point every 15 minutes.");
        },
    )
}

/// `volume mirror ls VOLUME`.
pub(in crate::handlers) fn list(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (volume, docker) = located(root)?;
    let (servers, listed) = crate::handlers::runtime()?.block_on(async {
        let servers = servers(matches, &volume, &docker).await?;
        let listed = mirrors(
            servers
                .ask(&servers.home.0, &docker, MirrorAsk::List)
                .await?,
        );
        Ok::<_, Error>((servers, listed))
    })?;
    let mut table = Table::new(
        ["MIRROR", "SERVER", "STATE"],
        format!("{volume} has no Mirrors. It's not protected yet."),
    );
    let mut rows = Vec::new();
    for mirror in &listed {
        let server = servers.name(&mirror.to);
        let (text, tone) = state(mirror, &server);
        table.row([
            Cell::from(format!("{volume}-{server}")),
            Cell::from(server.clone()),
            Cell::status(text.clone(), tone),
        ]);
        rows.push(json!({ "mirror": format!("{volume}-{server}"), "server": server, "state": text, "detail": mirror }));
    }
    out.list(
        &json!({ "volume": volume, "from": servers.home.1, "mirrors": rows }),
        &table,
    )
}

/// `volume mirror rm VOLUME-SERVER` without Cloud.
pub(super) fn remove(
    root: &ArgMatches,
    out: crate::ui::Answer,
    volume: &ployz_store::VolumeName,
    server: &MachineName,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (_, docker) = located_named(root, volume)?;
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
    let runtime = crate::handlers::runtime()?;
    let released = runtime.block_on(async {
        let servers = servers(matches, volume, &docker).await?;
        let target = servers.named(server)?;
        let Ok(Some(VolumeCopy::Slot { slot, .. })) = &target.copy else {
            return Err(Error::not_found(format!(
                "{server} holds no Mirror of {volume}."
            )));
        };
        let (target, slot) = (target.id, *slot);
        servers
            .ask(&target, &docker, MirrorAsk::Stop { slot })
            .await?;
        let released = servers
            .ask(
                &servers.home.0,
                &docker,
                MirrorAsk::Forget { to: target, slot },
            )
            .await
            .is_ok();
        Ok::<_, Error>(released)
    })?;
    out.reply(
        &json!({ "volume": volume, "server": server, "released": released }),
        || {
            crate::ui::stream(format_args!(
                "Stopped the Mirror of {volume} on {server}; its copy is in {server}'s Trash."
            ));
            if !released {
                crate::ui::note(format_args!(
                    "{volume}'s Server lets go of the points it kept for it within 15 minutes."
                ));
            }
        },
    )
}

fn located_named(
    root: &ArgMatches,
    volume: &ployz_store::VolumeName,
) -> Result<(ployz_store::VolumeName, DockerVolumeName), Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let view = store.read(&ployz_store::VolumeQuery {
        environment: store::environment(matches)?,
        volume: volume.clone(),
    })?;
    let (_, docker) =
        super::restore::docker_volume(&store, volume, &view.volume.volume.id, &view.environment)?;
    Ok((volume.clone(), docker))
}
