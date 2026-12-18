//! Tools on where a Volume's data is: show it, mirror and sync it, remove the
//! mirror, move it, release a move that stopped, and restore it from a copy.

use serde_json::{Value, json};

use super::ToolId;
use super::act::{Run, latest, operate, operations, resolve, roster, servers};
use super::cloud::{BackupsAnswer, CopiesAnswer, OperationsAnswer, SnapshotsAnswer, VolumeCopies};
use super::input::tool_input;
use super::machine::{Cx, Effect, Reach, Stop, Tool, store};
use super::refusal::{Call, Refusal};
use super::step::{
    Action, Ask, CloudQuery, Gate, RequestKey, ServerName, ServerRef, Subject, VolumeRun,
};
use ployz_store::catalog::NODE_NAME;
use ployz_store::{
    EnvironmentRef, NamespaceQuery, StageMove, VolumeName, VolumeQuery, VolumeView, VolumesQuery,
};

/// `volume_show` for `volume` where the call is.
fn volume_show(cx: &Cx<'_>, volume: &VolumeName) -> Call {
    let mut input = cx.place_args();
    input.insert("volume".into(), volume.as_str().into());
    Call::to(ToolId::VolumeShow, Value::Object(input))
}

/// The Volume the call names, read alone.
fn volume(
    cx: &mut Cx<'_>,
    environment: EnvironmentRef,
    volume: VolumeName,
    also: Option<Ask>,
) -> Result<(VolumeView, Option<Result<Value, ployz_core::RpcError>>), Stop> {
    let mut asks = vec![store(&VolumeQuery {
        environment,
        volume,
    })?];
    asks.extend(also);
    let mut answers = cx.read(asks)?.into_iter();
    let view = cx.view::<VolumeQuery>(answers.next())?;
    Ok((view, answers.next()))
}

/// Run `run` on the Volume `view` shows.
fn on_volume(
    cx: &mut Cx<'_>,
    view: &VolumeView,
    run: VolumeRun,
    key: (Option<RequestKey>, Option<String>),
    wait_seconds: u32,
) -> Result<Value, Stop> {
    let id = view.volume.volume.id.clone();
    let run = Run {
        at: view.environment.to_string(),
        subject: Subject::Volume { volume: id.clone() },
        action: Action::Volume { volume: id, run },
        read: volume_show(cx, &view.volume.volume.name),
    };
    operate(cx, run, key, wait_seconds)
}

tool_input! {
    pub(crate) struct VolumeShow {
        /// The Volume's name, e.g. `pgdata`. Omit for every Volume in the Environment.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        volume: Option<VolumeName>,
        @place,
    }
}

impl Tool for VolumeShow {
    const NAME: &'static str = "volume_show";
    const STATUS: ToolId = ToolId::VolumeShow;
    const TITLE: &'static str = "Show where a Volume's data is";
    const DESCRIPTION: &'static str = "Show where each Volume's data lives: which Server has the writable copy, which hold a Mirror, and whether it is deployed. When exactly one Volume is shown, it lists its snapshots, backups, recent runs and how each ended.";
    const EFFECT: Effect = Effect::Read;
    const REACH: Reach = Reach::CloudOnly {
        local_next: Some(ToolId::EnvironmentShow),
    };

    fn example() -> Value {
        json!({ "volume": "pgdata" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let environment = cx.scope(&self);
        let first = match &self.volume {
            Some(volume) => store(&VolumeQuery {
                environment: environment.clone(),
                volume: volume.clone(),
            })?,
            None => store(&VolumesQuery {
                environment: environment.clone(),
            })?,
        };
        let mut answers = cx
            .read(vec![first, store(&NamespaceQuery { environment })?])?
            .into_iter();
        let (place, volumes) = match &self.volume {
            Some(_) => {
                let view = cx.view::<VolumeQuery>(answers.next())?;
                (view.environment, vec![view.volume])
            }
            None => {
                let view = cx.view::<VolumesQuery>(answers.next())?;
                (view.environment, view.volumes)
            }
        };
        let namespace = cx.view::<NamespaceQuery>(answers.next())?;
        if volumes.is_empty() {
            return Ok(json!({ "at": place.to_string(), "volumes": [], "seen": null }));
        }
        let mut asks = vec![Ask::Cloud(CloudQuery::Copies {
            namespace: namespace.namespace.clone(),
            volume: self.volume,
        })];
        if let [one] = volumes.as_slice() {
            asks.push(operations(
                Subject::Volume {
                    volume: one.volume.id.clone(),
                },
                5,
            ));
            if one.recorded_storage.is_some() {
                asks.push(Ask::Cloud(CloudQuery::Snapshots {
                    namespace: namespace.namespace.clone(),
                    volume: one.volume.name.clone(),
                }));
                asks.push(Ask::Cloud(CloudQuery::Backups {
                    namespace: namespace.namespace,
                    volume: one.volume.name.clone(),
                }));
            }
        }
        let mut answers = cx.read(asks)?.into_iter();
        let copies = cx.cloud::<CopiesAnswer>(answers.next())?;
        let runs = answers
            .next()
            .map(|answer| cx.cloud::<OperationsAnswer>(Some(answer)))
            .transpose()?;
        let snapshots = answers
            .next()
            .and_then(|answer| cx.cloud::<SnapshotsAnswer>(Some(answer)).ok());
        let backups = answers
            .next()
            .and_then(|answer| cx.cloud::<BackupsAnswer>(Some(answer)).ok());
        let shown = volumes
            .iter()
            .map(|listing| {
                let name = &listing.volume.name;
                let found = copies.volumes.iter().find(|copy| copy.volume == *name);
                json!({
                    "volume": name,
                    "deployed": listing.deployed,
                    "writable_on": found.and_then(|copy| copy.writer.as_ref()).map(|server| server.name.as_str()),
                    "mirrors": found.map(|copy| copy.mirrors.iter().map(|mirror| json!({
                        "server": mirror.server.name.as_str(),
                        "state": mirror.state,
                        "newest_at": mirror.newest_at,
                    })).collect::<Vec<_>>()),
                    "snapshots": snapshots.as_ref().map(|answer| answer.snapshots.iter().map(|snapshot| json!({
                        "snapshot": snapshot.snapshot,
                        "kind": snapshot.kind,
                        "taken_at": snapshot.taken_at,
                    })).collect::<Vec<_>>()),
                    "backups": backups.as_ref().map(|answer| answer.backups.iter().map(|backup| json!({
                        "digest": backup.digest,
                        "tier": backup.tier,
                        "taken_at": backup.taken_at,
                        "kept_until": backup.kept_until,
                    })).collect::<Vec<_>>()),
                    "runs": runs
                        .as_ref()
                        .map(|page| page.operations.iter().map(latest).collect::<Vec<_>>()),
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({ "at": place.to_string(), "volumes": shown, "seen": copies.seen }))
    }
}

/// The copies of the Volume `view` shows, or a refusal when it has none yet.
fn copies_of<'a>(
    cx: &Cx<'_>,
    answer: &'a CopiesAnswer,
    view: &VolumeView,
) -> Result<&'a VolumeCopies, Stop> {
    let name = &view.volume.volume.name;
    answer
        .volumes
        .iter()
        .find(|copy| copy.volume == *name && copy.writer.is_some())
        .ok_or_else(|| {
            Refusal::conflict("That Volume has no data on a server yet; deploy it first")
                .with_next(volume_show(cx, name))
                .into()
        })
}

tool_input! {
    pub(crate) struct VolumeMirror {
        /// The Volume's name, e.g. `pgdata`.
        #[schemars(with = "String", pattern(NODE_NAME))]
        volume: VolumeName,
        /// Server to hold a Mirror, e.g. `db-2`, not the one with the writable copy.
        #[schemars(with = "String", pattern(NODE_NAME))]
        server: ServerName,
        @wait,
        @key,
        @approve,
        @place,
    }
}

impl Tool for VolumeMirror {
    const NAME: &'static str = "volume_mirror";
    const STATUS: ToolId = ToolId::VolumeShow;
    const TITLE: &'static str = "Mirror a Volume";
    const DESCRIPTION: &'static str = "Mirror a Volume onto another Server. The Mirror copies in the background and then pulls what changed every 15 minutes; the call returns before the first copy ends. Check it with `volume_show`.";
    const GATE: Gate = Gate::Cloud;
    const EFFECT: Effect = Effect::Change { idempotent: false };
    const REACH: Reach = Reach::CloudOnly {
        local_next: Some(ToolId::EnvironmentShow),
    };

    fn example() -> Value {
        json!({ "volume": "pgdata", "server": "db-2", "wait_seconds": 120 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let mut answers = cx
            .read(vec![
                store(&VolumeQuery {
                    environment: scope.clone(),
                    volume: self.volume.clone(),
                })?,
                store(&NamespaceQuery { environment: scope })?,
                servers(),
            ])?
            .into_iter();
        let view = cx.view::<VolumeQuery>(answers.next())?;
        let namespace = cx.view::<NamespaceQuery>(answers.next())?;
        let to = resolve(&roster(cx, answers.next())?, &self.server, "server", true)?.reference();
        let mut answers = cx
            .read(vec![Ask::Cloud(CloudQuery::Copies {
                namespace: namespace.namespace,
                volume: Some(self.volume.clone()),
            })])?
            .into_iter();
        let answer = cx.cloud::<CopiesAnswer>(answers.next())?;
        let copies = copies_of(cx, &answer, &view)?;
        if copies.writer.as_ref().map(|server| server.machine) == Some(to.machine) {
            return Err(Refusal::invalid(
                "That server has its writable copy; name another",
                "server",
            )
            .into());
        }
        if copies
            .mirrors
            .iter()
            .map(|mirror| mirror.server.machine)
            .chain(copies.mirror.as_ref().map(|mirror| mirror.server.machine))
            .any(|machine| machine == to.machine)
        {
            return Err(Refusal::conflict(
                "That server already holds a Mirror; it pulls what changed every 15 minutes",
            )
            .with_next(volume_show(cx, &view.volume.volume.name))
            .into());
        }
        on_volume(
            cx,
            &view,
            VolumeRun::Mirror { to },
            (self.request_key, self.approve),
            self.wait_seconds,
        )
    }
}

tool_input! {
    pub(crate) struct VolumeMove {
        /// The Volume's name, e.g. `pgdata`.
        #[schemars(with = "String", pattern(NODE_NAME))]
        volume: VolumeName,
        /// Server to move the writable copy and its Service to, e.g. `db-2`.
        #[schemars(with = "String", pattern(NODE_NAME))]
        to: ServerName,
        @place,
    }
}

impl Tool for VolumeMove {
    const NAME: &'static str = "volume_move";
    const STATUS: ToolId = ToolId::VolumeShow;
    const TITLE: &'static str = "Move a Volume to another Server";
    const DESCRIPTION: &'static str = "Move a Volume one Service writes, and that Service, to another Server. The move is staged into a new Volume and the next deploy runs it, stopping the Service only for the final copy; the Server needs a Mirror of it first, from `volume_mirror`.";
    const GATE: Gate = Gate::Cloud;
    // It only stages; the deploy that ships it is the one that stops the Service.
    const EFFECT: Effect = Effect::Change { idempotent: false };
    const REACH: Reach = Reach::CloudOnly {
        local_next: Some(ToolId::EnvironmentShow),
    };

    fn example() -> Value {
        json!({ "volume": "pgdata", "to": "db-2" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let mut answers = cx
            .read(vec![
                store(&VolumeQuery {
                    environment: scope.clone(),
                    volume: self.volume.clone(),
                })?,
                servers(),
                store(&NamespaceQuery {
                    environment: scope.clone(),
                })?,
            ])?
            .into_iter();
        let view = cx.view::<VolumeQuery>(answers.next())?;
        let answer = roster(cx, answers.next())?;
        let namespace = cx.view::<NamespaceQuery>(answers.next())?;
        let to = resolve(&answer, &self.to, "to", true)?.reference();
        let ([mount], false) = (
            view.volume.mounts.as_slice(),
            view.volume.volume.shared_writes,
        ) else {
            return Err(Refusal::invalid(
                "Only a Volume one Service writes moves; mount it in one Service without shared writes first",
                "volume",
            )
            .into());
        };
        stage_move(
            cx,
            scope,
            &view,
            mount.service.clone(),
            to,
            namespace.namespace,
        )
    }
}

fn stage_move(
    cx: &mut Cx<'_>,
    scope: EnvironmentRef,
    view: &VolumeView,
    service: ployz_core::ServiceName,
    to: ServerRef,
    namespace: ployz_core::Namespace,
) -> Result<Value, Stop> {
    let name = &view.volume.volume.name;
    let mut answers = cx
        .read(vec![Ask::Cloud(CloudQuery::Copies {
            namespace,
            volume: Some(name.clone()),
        })])?
        .into_iter();
    let answer = cx.cloud::<CopiesAnswer>(answers.next())?;
    let copies = copies_of(cx, &answer, view)?;
    if copies.writer.as_ref().map(|server| server.machine) == Some(to.machine) {
        return Err(Refusal::invalid("It already runs on that server; name another", "to").into());
    }
    if !copies
        .mirrors
        .iter()
        .any(|mirror| mirror.server.machine == to.machine)
    {
        let mut mirror = cx.place_args();
        mirror.insert("volume".into(), name.as_str().into());
        mirror.insert("server".into(), to.name.as_str().into());
        return Err(Refusal::conflict(format!(
            "{} holds no Mirror of {name} yet; mirror it there first",
            to.name.as_str()
        ))
        .with_next(Call::to(ToolId::VolumeMirror, Value::Object(mirror)))
        .into());
    }
    let staged = cx.write(&StageMove {
        id: cx.mint(None)?,
        environment: scope,
        service: service.clone(),
        volume: Some(name.clone()),
        to: to.machine,
        name: None,
        max_downtime_secs: None,
        keep_mirror: true,
    })?;
    Ok(json!({
        "at": staged.environment.to_string(),
        "service": service,
        "to": to.name.as_str(),
        "volume": staged.volume.name,
        "left": name,
        "staged": true,
        "next": Call::to(ToolId::DeployInput, Value::Object(cx.place_args())),
    }))
}

tool_input! {
    pub(crate) struct VolumeBackup {
        /// The Volume's name, e.g. `pgdata`.
        #[schemars(with = "String", pattern(NODE_NAME))]
        volume: VolumeName,
        @place,
    }
}

impl Tool for VolumeBackup {
    const NAME: &'static str = "volume_backup";
    const STATUS: ToolId = ToolId::VolumeShow;
    const TITLE: &'static str = "Back up a Volume now";
    const DESCRIPTION: &'static str = "Back a deployed Volume up to the bucket now. Its backup shows in `volume_show` once uploaded.";
    const EFFECT: Effect = Effect::Change { idempotent: true };
    const REACH: Reach = Reach::CloudOnly {
        local_next: Some(ToolId::EnvironmentShow),
    };

    fn example() -> Value {
        json!({ "volume": "pgdata" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let (view, _) = volume(cx, scope, self.volume, None)?;
        on_volume(cx, &view, VolumeRun::BackUp, (None, None), 0)
    }
}

tool_input! {
    pub(crate) struct VolumeRestore {
        /// The Volume's name, e.g. `pgdata`.
        #[schemars(with = "String", pattern(NODE_NAME))]
        volume: VolumeName,
        /// The snapshot to roll back to, by name: it is restored into a new Volume mounted in this one's place, and a person approves it.
        snapshot: String,
        @key,
        @approve,
        @place,
    }
}

impl Tool for VolumeRestore {
    const NAME: &'static str = "volume_restore";
    const STATUS: ToolId = ToolId::VolumeShow;
    const TITLE: &'static str = "Roll a Volume back to a snapshot";
    const DESCRIPTION: &'static str = "Roll the Volume back to one of its snapshots, restored into a new Volume mounted in its place. The Service runs on the restored data only after the next deploy.";
    const GATE: Gate = Gate::Cloud;
    // Each call restores into another new Volume.
    const EFFECT: Effect = Effect::Remove { idempotent: false };
    const REACH: Reach = Reach::CloudOnly {
        local_next: Some(ToolId::EnvironmentShow),
    };

    fn example() -> Value {
        json!({ "volume": "pgdata", "snapshot": "manual-20260101-120000" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let (view, _) = volume(cx, scope, self.volume, None)?;
        on_volume(
            cx,
            &view,
            VolumeRun::Rollback {
                snapshot: self.snapshot,
            },
            (self.request_key, self.approve),
            0,
        )
    }
}
