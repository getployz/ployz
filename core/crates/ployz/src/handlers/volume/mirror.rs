use std::time::{Duration, Instant};

use chrono::Utc;
use clap::{ArgMatches, Command};
use ployz_core::{
    DockerVolumeName, Hint, MachineId, MachineName, MachineTarget, Namespace, RpcErrorCode,
    SealingPublicKey, SlotId, SlotRole, VolumeCopy,
    authority::{
        MirrorStopStep, MirrorStopTerms, Signed, Signer, SignerKey, Timestamp,
        validity::MAX_LIFETIME_MILLIS,
    },
    baton::{MirrorAsk, MirrorVolumeRequest, VolumeMirror, VolumeMirrors, VolumeUsage},
    op,
};
use serde::Serialize;
use serde_json::json;

use super::restore::{Seen, copies};
use super::snapshot::{context, located};
use crate::cli::{Rerun, positional};
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::failover::{FailoverChoice, offered};
use crate::handlers::shared::disk::size;
use crate::handlers::{Error, leaf_matches, store};
use crate::ui::{Cell, Table, Tone};

const WAIT_POLL: Duration = Duration::from_secs(5);
const WAIT_PATIENCE: Duration = Duration::from_secs(24 * 3600);

pub(in crate::handlers) fn list_command(command: Command) -> Command {
    store::scoped(command.about("List a Volume's Mirrors and how far behind each is"))
        .arg(positional("volume", true).help("Volume name"))
}

struct Servers {
    client: crate::connect::Client,
    seen: Vec<Seen>,
    home: (MachineId, String),
    cluster: Option<SealingPublicKey>,
}

impl Servers {
    /// The Server `target` names: its Machine ID, else its name.
    fn named(&self, target: &str) -> Result<&Seen, Error> {
        let id = MachineId::parse(target).ok();
        self.seen
            .iter()
            .find(|seen| Some(seen.id) == id)
            .or_else(|| self.seen.iter().find(|seen| seen.name == target))
            .ok_or_else(|| Error::not_found(format!("No Server {target} is in this Cluster.")))
    }

    async fn ask(
        &self,
        on: &MachineId,
        docker: &DockerVolumeName,
        ask: MirrorAsk,
    ) -> Result<VolumeMirrors, Error> {
        asked(&self.client, on, docker, ask, None).await
    }

    fn mirror_on(
        &self,
        volume: &ployz_store::VolumeName,
        server: &str,
    ) -> Result<(MachineId, SlotId), Error> {
        let target = self.named(server)?;
        let Ok(Some(VolumeCopy::Slot { slot, .. })) = &target.copy else {
            return Err(Error::not_found(format!(
                "{} holds no Mirror of {volume}.",
                target.name
            )));
        };
        Ok((target.id, *slot))
    }

    async fn stop(
        &self,
        docker: &DockerVolumeName,
        (target, slot): (MachineId, SlotId),
        approval: Option<&Signed<MirrorStopStep>>,
        writer: Option<MachineId>,
    ) -> Result<bool, Error> {
        asked(
            &self.client,
            &target,
            docker,
            MirrorAsk::Stop { slot },
            approval,
        )
        .await?;
        let Some(writer) = writer else {
            return Ok(false);
        };
        Ok(asked(
            &self.client,
            &writer,
            docker,
            MirrorAsk::Forget { to: target, slot },
            approval,
        )
        .await
        .is_ok())
    }
}

async fn asked(
    client: &crate::connect::Client,
    on: &MachineId,
    docker: &DockerVolumeName,
    ask: MirrorAsk,
    approval: Option<&Signed<MirrorStopStep>>,
) -> Result<VolumeMirrors, Error> {
    Ok(client
        .call_shared::<op::MirrorVolume>(
            MirrorVolumeRequest {
                name: docker.clone(),
                ask,
                approval: approval.cloned(),
            },
            Call::once()
                .to(&MachineTarget::from(on))
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .map_err(crate::connect::rpc_error)?)
}

async fn servers(
    matches: &ArgMatches,
    volume: &ployz_store::VolumeName,
    docker: &DockerVolumeName,
) -> Result<Servers, Error> {
    let client = crate::handlers::route::connect(matches, context(matches)).await?;
    servers_on(client, volume, docker).await
}

async fn servers_on(
    client: crate::connect::Client,
    volume: &ployz_store::VolumeName,
    docker: &DockerVolumeName,
) -> Result<Servers, Error> {
    let (servers, home) = seen_on(client, docker).await?;
    let home = home.ok_or_else(|| {
        Error::not_found(format!(
            "No Server holds {volume}'s writer right now, so nothing can mirror it."
        ))
    })?;
    Ok(Servers { home, ..servers })
}

async fn seen_on(
    client: crate::connect::Client,
    docker: &DockerVolumeName,
) -> Result<(Servers, Option<(MachineId, String)>), Error> {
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
        .map(|seen| (seen.id, seen.name.clone()));
    let cluster = ployz_core::cluster_sealing_key(rows.machines().map(|row| &row.machine));
    let servers = Servers {
        client,
        seen,
        home: (MachineId::random(), String::new()),
        cluster,
    };
    Ok((servers, home))
}

fn mirrors(answer: VolumeMirrors) -> Vec<VolumeMirror> {
    match answer {
        VolumeMirrors::Mirrors { mirrors, .. } => mirrors,
        VolumeMirrors::Started { .. } | VolumeMirrors::Stopped => Vec::new(),
    }
}

const LAGGING_AFTER_SECONDS: i64 = 3 * ployz_core::baton::MIRROR_PULL_EVERY.as_secs() as i64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "MirrorKind")]
pub enum Kind {
    NotAnswering,
    Lagging,
    Copying,
    NotReady,
    Live,
    Unprotected,
}

fn state(mirror: &VolumeMirror, server: &str) -> (String, Tone, Kind) {
    state_at(mirror, server, Utc::now().timestamp())
}

fn state_at(mirror: &VolumeMirror, server: &str, now_unix_seconds: i64) -> (String, Tone, Kind) {
    if mirror.silent.is_some() {
        return ("Not answering".to_owned(), Tone::Bad, Kind::NotAnswering);
    }
    if let Some(failure) = &mirror.failure {
        let no_room = ["space", "quota", "room"]
            .iter()
            .any(|word| failure.contains(word));
        return if no_room {
            (
                format!("Lagging: no room on {server}"),
                Tone::Bad,
                Kind::Lagging,
            )
        } else {
            (format!("Lagging: {failure}"), Tone::Bad, Kind::Lagging)
        };
    }
    let age = mirror
        .newest
        .as_ref()
        .map(|newest| (now_unix_seconds - newest.created_unix_seconds).max(0));
    if let Some(age) = age.filter(|age| *age > LAGGING_AFTER_SECONDS) {
        return (
            format!("Lagging · {} min old", age / 60),
            Tone::Bad,
            Kind::Lagging,
        );
    }
    if let Some(copying) = &mirror.copying {
        let of = copying
            .total
            .map_or_else(String::new, |total| format!(" of {}", size(total)));
        return (
            format!("Copying {}{of}", size(copying.sent)),
            Tone::Change,
            Kind::Copying,
        );
    }
    match age {
        Some(age) => (
            format!("Live · {} min old", age / 60),
            Tone::Good,
            Kind::Live,
        ),
        None => (
            "Not protected yet".to_owned(),
            Tone::Change,
            Kind::Unprotected,
        ),
    }
}

fn takes_over(offered: &[FailoverChoice], machine: MachineId, slot: SlotId) -> bool {
    offered
        .iter()
        .any(|choice| choice.server == machine && choice.slot == slot && choice.blocked.is_none())
}

fn within_a_pull() -> String {
    format!(
        "ready within {} min",
        ployz_core::baton::MIRROR_PULL_EVERY.as_secs() / 60
    )
}

fn not_ready() -> (String, Tone, Kind) {
    (
        "Not ready to take over".to_owned(),
        Tone::Change,
        Kind::NotReady,
    )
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
            Some(mirror) => {
                let (shown, _, kind) = state(mirror, to.as_str());
                if kind != Kind::Live {
                    shown
                } else {
                    let offer = offered(&servers.client, target, to.to_string(), &docker).await;
                    if takes_over(offer.as_slice(), target, slot) {
                        shown
                    } else {
                        let running = matches!(
                            servers.ask(&servers.home.0, &docker, MirrorAsk::List).await,
                            Ok(VolumeMirrors::Mirrors {
                                usage: Some(VolumeUsage {
                                    running: Some(_),
                                    ..
                                }),
                                ..
                            })
                        );
                        if running {
                            format!("{} · {}", not_ready().0, within_a_pull())
                        } else {
                            not_ready().0
                        }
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
}

pub(crate) struct Started {
    target: MachineId,
    pub(crate) slot: SlotId,
    mirror: Option<VolumeMirror>,
}

async fn start(
    servers: &Servers,
    volume: &ployz_store::VolumeName,
    docker: &DockerVolumeName,
    to: &str,
) -> Result<Started, Error> {
    let request = uuid::Uuid::now_v7().simple().to_string();
    let Seen {
        id: target,
        name: to,
        copy,
        ..
    } = servers.named(to)?;
    let target = *target;
    let holds_a_copy = matches!(copy, Ok(Some(VolumeCopy::Slot { .. })));
    if target == servers.home.0 {
        return Err(Error::usage(format!(
            "{to} writes {volume}, so it can't also hold its Mirror; name another Server."
        )));
    }
    let slot = match servers
        .ask(
            &target,
            docker,
            MirrorAsk::Start {
                home: servers.home.0,
                request,
            },
        )
        .await
        .map_err(|refused| match holds_a_copy {
            true => refused.hint(Hint::Next(format!(
                "ployz volume mirror rm {volume} --on {to}"
            ))),
            false => refused,
        })? {
        VolumeMirrors::Started { slot } => slot,
        VolumeMirrors::Stopped | VolumeMirrors::Mirrors { .. } => {
            return Err(Error::coded(
                RpcErrorCode::Conflict,
                format!("{to} stopped this Mirror of {volume} already; run the command again."),
            ));
        }
    };
    let mirror = mirrors(
        servers
            .ask(
                &servers.home.0,
                docker,
                MirrorAsk::Pull { to: target, slot },
            )
            .await?,
    )
    .into_iter()
    .next();
    Ok(Started {
        target,
        slot,
        mirror,
    })
}

/// Start a Mirror of `volume` on `to` over `client`, as `volume mirror` does without
/// waiting for its first copy.
pub(crate) async fn add_on(
    client: crate::connect::Client,
    volume: &ployz_store::VolumeName,
    docker: &DockerVolumeName,
    to: &MachineTarget,
) -> Result<Started, Error> {
    let servers = servers_on(client, volume, docker).await?;
    start(&servers, volume, docker, to.as_str()).await
}

/// Stop the Mirror of `volume` on `server` over `client`, as `volume mirror rm` does, with
/// a person's approval an Operator's client needs. Whether the Volume's Server let go of
/// the points it kept for it at once.
pub(crate) async fn remove_on(
    client: crate::connect::Client,
    volume: &ployz_store::VolumeName,
    docker: &DockerVolumeName,
    server: &MachineTarget,
    approval: Option<&Signed<MirrorStopStep>>,
) -> Result<bool, Error> {
    let servers = servers_on(client, volume, docker).await?;
    let mirror = servers.mirror_on(volume, server.as_str())?;
    let writer = servers.home.0;
    servers.stop(docker, mirror, approval, Some(writer)).await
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
    let next = places.pull_now(&volume);
    out.reply(&json!({ "volume": volume, "places": places }), || {
        crate::ui::rows(&table);
        for next in next {
            crate::ui::hint(&Hint::Next(next));
        }
    })
}

#[derive(Debug, Serialize, ts_rs::TS)]
pub struct Places {
    /// The Server that writes it; none while no Server says it does.
    pub(in crate::handlers) server: Option<String>,
    pub(in crate::handlers) machine: Option<MachineId>,
    pub(in crate::handlers) in_use: Option<String>,
    pub(in crate::handlers) usage: Option<VolumeUsage>,
    /// Said once its data passes 90% of its size limit.
    pub(in crate::handlers) warning: Option<String>,
    pub(in crate::handlers) mirrors: Vec<Placed>,
    pub(in crate::handlers) not_in_use: Vec<Kept>,
    pub(in crate::handlers) silent: Vec<Kept>,
    /// While no Server says it writes the Volume: the Server its last Server handed it to.
    pub(in crate::handlers) handed_to: Option<HandedTo>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
pub struct HandedTo {
    pub(in crate::handlers) server: String,
    pub(in crate::handlers) machine: MachineId,
    pub(in crate::handlers) answering: bool,
}

#[derive(Debug, Serialize, ts_rs::TS)]
pub struct Placed {
    /// `VOLUME-SERVER`, as `volume mirror rm` takes it.
    pub(in crate::handlers) mirror: String,
    pub(in crate::handlers) server: String,
    pub(in crate::handlers) machine: MachineId,
    pub(in crate::handlers) slot: SlotId,
    /// When the newest point the Mirror holds was taken; writes after it are only on the
    /// Volume's own Server.
    pub(in crate::handlers) newest_unix_seconds: Option<i64>,
    pub(in crate::handlers) state: String,
    #[ts(type = "\"good\" | \"change\" | \"bad\"")]
    #[serde(serialize_with = "tone_word")]
    pub(in crate::handlers) tone: Tone,
    pub(in crate::handlers) kind: Kind,
    pub(in crate::handlers) size_bytes: Option<u64>,
    /// When a Mirror that isn't ready to take over becomes ready, as far as anyone can say.
    pub(in crate::handlers) ready: Option<String>,
}

impl Placed {
    pub(in crate::handlers) fn shown(&self) -> String {
        match &self.ready {
            Some(ready) => format!("{} · {ready}", self.state),
            None => self.state.clone(),
        }
    }
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "PlaceNote")]
pub struct Kept {
    pub(in crate::handlers) server: String,
    pub(in crate::handlers) why: String,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde hands a serializer a reference"
)]
fn tone_word<S: serde::Serializer>(tone: &Tone, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(match tone {
        Tone::Good => "good",
        Tone::Bad => "bad",
        Tone::Change | Tone::Muted | Tone::Name | Tone::Link | Tone::Label => "change",
    })
}

impl Places {
    fn demote_unoffered(&mut self, offered: &[FailoverChoice]) {
        for placed in &mut self.mirrors {
            if placed.kind == Kind::Live && !takes_over(offered, placed.machine, placed.slot) {
                (placed.state, placed.tone, placed.kind) = not_ready();
            }
        }
    }

    fn say_when_ready(&mut self) {
        let away = match self.silent.as_slice() {
            [away] if self.server.is_none() => Some(away.server.clone()),
            _ => None,
        };
        let pulls = self.pulls();
        for placed in &mut self.mirrors {
            if placed.kind != Kind::NotReady {
                continue;
            }
            placed.ready = if pulls {
                Some(within_a_pull())
            } else {
                away.as_ref()
                    .filter(|away| **away != placed.server)
                    .map(|away| format!("ready once {away} answers"))
            };
        }
    }

    fn pulls(&self) -> bool {
        self.server.is_some() && self.in_use.is_some()
    }

    pub(in crate::handlers) fn pull_now(&self, volume: &impl std::fmt::Display) -> Vec<String> {
        if !self.pulls() {
            return Vec::new();
        }
        self.mirrors
            .iter()
            .filter(|placed| placed.kind == Kind::NotReady)
            .map(|placed| format!("ployz volume mirror {volume} --to {} --wait", placed.server))
            .collect()
    }

    pub(in crate::handlers) fn used(&self) -> Option<String> {
        let usage = self.usage.as_ref()?;
        let of = usage
            .limit_bytes
            .map_or_else(String::new, |limit| format!(" of {}", size(limit)));
        Some(format!(
            "{}{of} · snapshots {}",
            size(usage.used_bytes),
            size(usage.snapshot_bytes)
        ))
    }

    pub(in crate::handlers) fn protection(&self) -> (String, Tone) {
        if self
            .mirrors
            .iter()
            .all(|mirror| mirror.kind == Kind::Unprotected)
        {
            return ("Not protected yet".to_owned(), Tone::Change);
        }
        let worst = self
            .mirrors
            .iter()
            .find(|mirror| matches!(mirror.tone, Tone::Bad))
            .or_else(|| self.mirrors.first());
        match (worst, self.mirrors.len()) {
            (Some(mirror), 1) => (mirror.shown(), mirror.tone),
            (Some(mirror), count) => (format!("{count} · {}", mirror.shown()), mirror.tone),
            (None, _) => ("Not protected yet".to_owned(), Tone::Change),
        }
    }
}

pub(crate) async fn places(
    client: &crate::connect::Client,
    rows: &ployz_core::RuntimeView,
    volume: &ployz_store::VolumeName,
    (docker, moved_from): (&DockerVolumeName, Option<&DockerVolumeName>),
) -> Places {
    let seen = copies(client, rows, docker, false).await;
    let mut places = Places {
        server: None,
        machine: None,
        in_use: None,
        usage: None,
        warning: None,
        mirrors: Vec::new(),
        not_in_use: Vec::new(),
        silent: Vec::new(),
        handed_to: None,
    };
    let home = seen.iter().find(|seen| {
        matches!(
            seen.copy,
            Ok(Some(VolumeCopy::Root {
                readonly: false,
                ..
            }))
        )
    });
    let mut listed = None;
    let mut left = Vec::new();
    if let Some(home) = home {
        places.server = Some(home.name.clone());
        places.machine = Some(home.id);
        match asked(client, &home.id, docker, MirrorAsk::List, None).await {
            Ok(VolumeMirrors::Mirrors {
                mirrors,
                usage,
                left: older,
            }) => {
                places.in_use = usage.as_ref().and_then(|usage| usage.running.clone());
                places.usage = usage;
                listed = Some(mirrors);
                left = older;
            }
            Ok(_) => {}
            Err(error) => places.silent.push(Kept {
                server: home.name.clone(),
                why: format!("didn't list its Mirrors: {error}"),
            }),
        }
    }
    if let Some(usage) = &places.usage
        && let Some(limit) = usage.limit_bytes
        && u128::from(usage.used_bytes) * 10 >= u128::from(limit) * 9
    {
        places.warning = Some(format!(
            "Nearly full: {} of {}",
            size(usage.used_bytes),
            size(limit)
        ));
    }
    sort(&mut places, volume, &seen, listed.as_deref(), &left);
    let live = places
        .mirrors
        .iter()
        .filter(|placed| placed.kind == Kind::Live)
        .map(|placed| offered(client, placed.machine, placed.server.clone(), docker));
    let offered: Vec<_> = futures_util::future::join_all(live)
        .await
        .into_iter()
        .flatten()
        .collect();
    places.demote_unoffered(&offered);
    if places.server.is_none() {
        let left = match moved_from {
            Some(from) => copies(client, rows, from, false)
                .await
                .into_iter()
                .map(|seen| (seen, from))
                .collect(),
            None => Vec::new(),
        };
        let roots = seen
            .iter()
            .map(|seen| (seen, docker))
            .chain(left.iter().map(|(seen, from)| (seen, *from)));
        places.handed_to = handed_to(client, roots).await.map(|to| {
            let server = seen
                .iter()
                .find(|seen| seen.id == to)
                .map_or_else(|| to.to_string(), |seen| seen.name.clone());
            let answering = !places.silent.iter().any(|kept| kept.server == server);
            HandedTo {
                server,
                machine: to,
                answering,
            }
        });
    }
    places.say_when_ready();
    places
}

fn sort(
    places: &mut Places,
    volume: &ployz_store::VolumeName,
    seen: &[Seen],
    listed: Option<&[VolumeMirror]>,
    left: &[(MachineId, SlotId)],
) {
    for seen in seen {
        let name = seen.name.clone();
        match &seen.copy {
            Err(super::restore::Unseen::Silent(why)) => places.silent.push(Kept {
                server: name,
                why: why.clone(),
            }),
            Err(super::restore::Unseen::Unfenced) => places.silent.push(Kept {
                server: name,
                why: "needs a newer Ployz to say what it holds".to_owned(),
            }),
            Ok(None) => {}
            Ok(Some(VolumeCopy::Root { readonly: true, .. })) => places.not_in_use.push(Kept {
                server: name,
                why: "read-only; no Server writes it".to_owned(),
            }),
            Ok(Some(VolumeCopy::Root { .. })) => {}
            Ok(Some(VolumeCopy::Slot {
                role: Some(SlotRole::OldCopy),
                ..
            })) => places.not_in_use.push(Kept {
                server: name,
                why: "an old copy a move left".to_owned(),
            }),
            Ok(Some(VolumeCopy::Slot { slot, .. })) if left.contains(&(seen.id, *slot)) => {
                places.not_in_use.push(Kept {
                    server: name,
                    why: "an old copy from before the Service started without this Server"
                        .to_owned(),
                });
            }
            Ok(Some(VolumeCopy::Slot { .. }))
                if listed
                    .is_some_and(|listed| !listed.iter().any(|mirror| mirror.to == seen.id)) =>
            {
                places.not_in_use.push(Kept {
                    server: name,
                    why: "not a Mirror its writer follows; a move can't land on it".to_owned(),
                });
            }
            Ok(Some(VolumeCopy::Slot { slot, newest, .. })) => {
                let tracked = listed
                    .into_iter()
                    .flatten()
                    .find(|mirror| mirror.to == seen.id);
                let (state, tone, kind) = match tracked {
                    Some(mirror) => state(mirror, &name),
                    None => state(
                        &VolumeMirror {
                            to: seen.id,
                            slot: *slot,
                            newest: newest.clone(),
                            copying: None,
                            pulling: None,
                            failure: None,
                            silent: None,
                            size_bytes: None,
                        },
                        &name,
                    ),
                };
                places.mirrors.push(Placed {
                    mirror: format!("{volume}-{name}"),
                    server: name,
                    machine: seen.id,
                    slot: *slot,
                    newest_unix_seconds: tracked
                        .and_then(|mirror| mirror.newest.as_ref())
                        .or(newest.as_ref())
                        .map(|point| point.created_unix_seconds),
                    state,
                    tone,
                    kind,
                    size_bytes: tracked.and_then(|mirror| mirror.size_bytes),
                    ready: None,
                });
            }
        }
    }
    for mirror in listed.into_iter().flatten() {
        if places
            .mirrors
            .iter()
            .any(|placed| placed.slot == mirror.slot)
        {
            continue;
        }
        let name = seen
            .iter()
            .find(|seen| seen.id == mirror.to)
            .map_or_else(|| mirror.to.to_string(), |seen| seen.name.clone());
        let (state, tone, kind) = match places.silent.iter().position(|kept| kept.server == name) {
            Some(at) => {
                places.silent.remove(at);
                ("Not answering".to_owned(), Tone::Bad, Kind::NotAnswering)
            }
            None => state(mirror, &name),
        };
        places.mirrors.push(Placed {
            mirror: format!("{volume}-{name}"),
            server: name,
            machine: mirror.to,
            slot: mirror.slot,
            newest_unix_seconds: mirror
                .newest
                .as_ref()
                .map(|point| point.created_unix_seconds),
            state,
            tone,
            kind,
            size_bytes: mirror.size_bytes,
            ready: None,
        });
    }
}

async fn handed_to<'a>(
    client: &crate::connect::Client,
    roots: impl Iterator<Item = (&'a Seen, &'a DockerVolumeName)>,
) -> Option<MachineId> {
    use ployz_core::baton::BatonStatusRequest;
    for (seen, name) in roots {
        let Ok(Some(VolumeCopy::Root {
            readonly: true,
            origin,
            ..
        })) = &seen.copy
        else {
            continue;
        };
        let Ok(status) = client
            .call_shared::<op::BatonStatus>(
                BatonStatusRequest::default(),
                Call::once()
                    .to(&MachineTarget::from(&seen.id))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
        else {
            continue;
        };
        let origin = origin.unwrap_or_else(|| ployz_core::VolumeOrigin::legacy(name));
        if let Some(to) = status
            .batons
            .iter()
            .find_map(|kept| hands_to(&kept.record, origin, seen.id))
        {
            return Some(to);
        }
    }
    None
}

fn hands_to(
    record: &ployz_core::baton::Record<ployz_core::baton::MachineIds>,
    origin: ployz_core::VolumeOrigin,
    me: MachineId,
) -> Option<MachineId> {
    use ployz_core::baton::{Record, To};
    let (to, gave): (Option<MachineId>, Vec<ployz_core::VolumeOrigin>) = match record {
        Record::Passed(passed) => (passed.successor, passed.gave.clone()),
        Record::Passing(passing) => match passing.pass.to {
            To::Machine(to) => (
                Some(to),
                passing
                    .held
                    .volumes
                    .iter()
                    .map(|mount| mount.volume)
                    .collect(),
            ),
            To::Itself | To::Nobody => (None, Vec::new()),
        },
        Record::Held(_) => (None, Vec::new()),
    };
    to.filter(|to| *to != me && gave.contains(&origin))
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
