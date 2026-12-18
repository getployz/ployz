//! Non-CLI Mirror inspection and control operations shared by `sdk` and `ployz volume mirror`.

use chrono::Utc;
use ployz_core::{
    DockerVolumeName, Hint, MachineId, MachineTarget, MirrorVolumeRequest, RpcErrorCode,
    SealingPublicKey, SlotId, SlotRole, VolumeCopy,
    authority::{MirrorStopStep, Signed},
    baton::{MirrorAsk, VolumeMirror, VolumeMirrors, VolumeUsage},
    op,
};
use serde::Serialize;

use super::format_size as size;
use super::restore::{Seen, Unseen, copies};
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::failover::{FailoverChoice, offered};
use crate::failure::Failure as Error;
use crate::ui::Tone;

pub struct Servers {
    pub client: crate::connect::Client,
    pub seen: Vec<Seen>,
    pub home: (MachineId, String),
    pub cluster: Option<SealingPublicKey>,
}

impl Servers {
    /// The Server `target` names: its Machine ID, else its name.
    ///
    /// # Errors
    /// Returns `not_found` when no Server in the Cluster matches `target`, and `ambiguous`
    /// when several share the name.
    pub fn named(&self, target: &str) -> Result<&Seen, Error> {
        let id = MachineId::parse(target).ok();
        if let Some(seen) = self.seen.iter().find(|seen| Some(seen.id) == id) {
            return Ok(seen);
        }
        let named = self
            .seen
            .iter()
            .filter(|seen| seen.name == target)
            .collect();
        match ployz_core::NameMatches::from_matches(named) {
            ployz_core::NameMatches::One(seen) => Ok(seen),
            ployz_core::NameMatches::None => Err(Error::not_found(format!(
                "No Server {target} is in this Cluster."
            ))),
            several @ ployz_core::NameMatches::Ambiguous { .. } => {
                Err(ambiguous(target, several.iter().map(|seen| seen.id)))
            }
        }
    }

    /// # Errors
    /// Returns transport or daemon RPC errors.
    pub async fn ask(
        &self,
        on: &MachineId,
        docker: &DockerVolumeName,
        ask: MirrorAsk,
    ) -> Result<VolumeMirrors, Error> {
        asked(&self.client, on, docker, ask, None).await
    }

    /// # Errors
    /// Returns `not_found` when `server` does not exist or holds no Mirror of `volume`.
    pub fn mirror_on(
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

    /// # Errors
    /// Returns transport or daemon RPC errors if stopping the mirror fails.
    pub async fn stop(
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

/// # Errors
/// Returns transport or daemon RPC errors.
pub async fn asked(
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

/// # Errors
/// Returns `not_found` when no Server currently holds `volume`'s writer.
pub async fn servers_on(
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

/// # Errors
/// Returns transport or daemon RPC errors reading the Cluster runtime rows.
pub async fn seen_on(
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

#[must_use]
pub fn mirrors(answer: VolumeMirrors) -> Vec<VolumeMirror> {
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

#[must_use]
pub fn state(mirror: &VolumeMirror, server: &str) -> (String, Tone, Kind) {
    state_at(mirror, server, Utc::now().timestamp())
}

#[must_use]
pub fn state_at(
    mirror: &VolumeMirror,
    server: &str,
    now_unix_seconds: i64,
) -> (String, Tone, Kind) {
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

#[must_use]
pub fn takes_over(offered: &[FailoverChoice], machine: MachineId, slot: SlotId) -> bool {
    offered
        .iter()
        .any(|choice| choice.server == machine && choice.slot == slot && choice.blocked.is_none())
}

fn within_a_pull() -> String {
    format!(
        "next pull within {} min",
        ployz_core::baton::MIRROR_PULL_EVERY.as_secs() / 60
    )
}

#[must_use]
pub fn not_ready() -> (String, Tone, Kind) {
    (
        "Not ready to take over".to_owned(),
        Tone::Change,
        Kind::NotReady,
    )
}

pub struct Started {
    pub target: MachineId,
    pub slot: SlotId,
    pub mirror: Option<VolumeMirror>,
}

/// # Errors
/// Returns usage, conflict, or daemon RPC errors when starting the Mirror fails.
pub async fn start(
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
///
/// # Errors
/// Returns errors from resolving the writer or starting the Mirror.
pub async fn add_on(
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
///
/// # Errors
/// Returns errors from resolving the Mirror or stopping it.
pub async fn remove_on(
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

/// Several Servers share the name `target`, so none is picked: each goes by its Machine ID.
pub fn ambiguous(target: &str, ids: impl Iterator<Item = MachineId>) -> Error {
    let ids = ids.map(|id| id.to_string()).collect::<Vec<_>>();
    Error::ambiguous(format!(
        "Several Servers are named {target}. Name one by its Machine ID: {}.",
        ids.join(", ")
    ))
}

#[derive(Debug, Serialize, ts_rs::TS)]
pub struct Places {
    /// The Server that writes it; none while no Server says it does.
    pub server: Option<String>,
    pub machine: Option<MachineId>,
    pub in_use: Option<String>,
    pub usage: Option<VolumeUsage>,
    /// Said once its data passes 90% of its size limit.
    pub warning: Option<String>,
    pub mirrors: Vec<Placed>,
    pub not_in_use: Vec<Kept>,
    pub silent: Vec<Kept>,
    /// While no Server says it writes the Volume: the Server its last Server handed it to.
    pub handed_to: Option<HandedTo>,
}

#[derive(Debug, Serialize, ts_rs::TS)]
pub struct HandedTo {
    pub server: String,
    pub machine: MachineId,
    pub answering: bool,
}

#[derive(Debug, Serialize, ts_rs::TS)]
pub struct Placed {
    /// `VOLUME-SERVER`, as `volume mirror rm` takes it.
    pub mirror: String,
    pub server: String,
    pub machine: MachineId,
    pub slot: SlotId,
    /// When the newest point the Mirror holds was taken; writes after it are only on the
    /// Volume's own Server.
    pub newest_unix_seconds: Option<i64>,
    pub state: String,
    #[ts(type = "\"good\" | \"change\" | \"bad\"")]
    #[serde(serialize_with = "tone_word")]
    pub tone: Tone,
    pub kind: Kind,
    pub size_bytes: Option<u64>,
    pub ready_when: Option<String>,
}

impl Placed {
    #[must_use]
    pub fn shown(&self) -> String {
        match &self.ready_when {
            Some(when) => format!("{} · {when}", self.state),
            None => self.state.clone(),
        }
    }
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "PlaceNote")]
pub struct Kept {
    pub server: String,
    pub why: String,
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
    pub fn demote_unoffered(&mut self, offered: &[FailoverChoice]) {
        for placed in &mut self.mirrors {
            if placed.kind == Kind::Live && !takes_over(offered, placed.machine, placed.slot) {
                (placed.state, placed.tone, placed.kind) = not_ready();
            }
        }
    }

    pub fn say_when_ready(&mut self) {
        if !self.pulls() {
            return;
        }
        for placed in &mut self.mirrors {
            if placed.kind == Kind::NotReady {
                placed.ready_when = Some(within_a_pull());
            }
        }
    }

    #[must_use]
    pub fn pulls(&self) -> bool {
        self.server.is_some() && self.in_use.is_some()
    }

    #[must_use]
    pub fn used(&self) -> Option<String> {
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

    #[must_use]
    pub fn protection(&self) -> (String, Tone) {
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

pub async fn places(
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

pub fn sort(
    places: &mut Places,
    volume: &ployz_store::VolumeName,
    seen: &[Seen],
    listed: Option<&[VolumeMirror]>,
    left: &[(MachineId, SlotId)],
) {
    for seen in seen {
        let name = seen.name.clone();
        match &seen.copy {
            Err(Unseen::Silent(why)) => places.silent.push(Kept {
                server: name,
                why: why.clone(),
            }),
            Err(Unseen::Unfenced) => places.silent.push(Kept {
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
                    ready_when: None,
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
            ready_when: None,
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

#[must_use]
pub fn hands_to(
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
