//! Volume runs: a Mirror, full Sync, Mirror removal, Move, Release, Restore or resize of one Volume,
//! which Ployz Cloud runs across its Servers. The CLI starts one, reads them back, and with `--wait`
//! follows one until it ends. A plain Sync is no run: Cloud hands the Mirror its pull and answers.
//! Without Cloud there are none: Volumes stay put, and only a Restore runs, from the CLI.

use crate::cloud;
use crate::ui::Next;
use std::time::Duration;

use clap::{ArgMatches, Command};
use ployz_core::{Hint, MachineName, ProvisionedVolumeMaximumBytes, RpcErrorCode};
use ployz_store::{
    EnvironmentId, EnvironmentName, EnvironmentSummary, ProjectName, VolumeId, VolumeName,
    VolumeQuery, VolumeView, VolumesQuery,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};

use super::super::store::{self, Backend};
use super::super::{Error, leaf_matches};
use crate::cli::{positional, switch, value};
use crate::cloud::account::{Credential, StoreCallError};
use crate::ui::{Cell, Fields, Table, Tone};

/// How a waiting command looks at its run. `Default` is production's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Pacing {
    /// How long between two reads of a run that has not ended.
    pub(crate) poll: Duration,
}

impl Default for Pacing {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(2),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct VolumeRunId(String);

impl VolumeRunId {
    pub(crate) fn parse(id: &str) -> Result<Self, Error> {
        uuid::Uuid::parse_str(id)
            .map(|id| Self(id.hyphenated().to_string()))
            .map_err(|_| {
                Error::usage("Expected a Volume run ID, as `ployz volume runs VOLUME` lists them")
            })
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for VolumeRunId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum VolumeRunKind {
    Mirror,
    Sync,
    DeleteMirror,
    Move,
    Release,
    Restore,
    Resize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum VolumeRunState {
    Requested,
    Running,
    Done,
    Failed,
    Cancelled,
    Lost,
    NotStarted,
    Yielded,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum MaybeKnown<T> {
    Known(T),
    Unknown(String),
}

impl MaybeKnown<VolumeRunState> {
    const fn ended(&self) -> bool {
        match self {
            Self::Known(VolumeRunState::Requested | VolumeRunState::Running) => false,
            Self::Known(_) | Self::Unknown(_) => true,
        }
    }

    const fn tone(&self) -> Tone {
        match self {
            Self::Known(VolumeRunState::Requested | VolumeRunState::Running) => Tone::Change,
            Self::Known(VolumeRunState::Done) => Tone::Good,
            Self::Known(
                VolumeRunState::Failed
                | VolumeRunState::Cancelled
                | VolumeRunState::Lost
                | VolumeRunState::NotStarted
                | VolumeRunState::Yielded,
            ) => Tone::Bad,
            Self::Unknown(_) => Tone::Muted,
        }
    }
}

/// What a run was asked for; each kind sets only its own fields.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct VolumeRunArgs {
    /// Mirror and Move: the Server that gets the Mirror, or the Volume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) to: Option<MachineName>,
    /// Sync: whether it copies everything again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) full: Option<bool>,
    /// Mirror removal: the Server whose Mirror goes; none for every Mirror.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) slot: Option<MachineName>,
    /// Mirror removal: the Volume name typed to confirm losing the last copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) confirmed_name: Option<String>,
    /// Restore: the Server whose copy becomes the writer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) from: Option<MachineName>,
    /// Resize: the size every copy is asked to hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) maximum_bytes: Option<ProvisionedVolumeMaximumBytes>,
}

/// One Volume run as Cloud keeps it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct VolumeRun {
    pub(crate) id: VolumeRunId,
    pub(crate) volume_id: VolumeId,
    pub(crate) volume_name: String,
    pub(crate) kind: MaybeKnown<VolumeRunKind>,
    pub(crate) args: VolumeRunArgs,
    /// Cloud started it for a Volume no config holds any more.
    pub(crate) orphan: bool,
    pub(crate) state: MaybeKnown<VolumeRunState>,
    /// Why it failed or was refused.
    pub(crate) message: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) finished_at: Option<String>,
}

/// The Environment a run is asked in, by name, as Cloud reads the Store with it.
#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct RunEnvironment {
    pub(crate) project: ProjectName,
    pub(crate) environment: EnvironmentName,
}

/// What `POST volumes/{id}/runs` asks for.
#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct RunRequest {
    pub(crate) environment: RunEnvironment,
    #[serde(flatten)]
    pub(crate) ask: RunAsk,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum RunAsk {
    Mirror {
        to: MachineName,
    },
    Sync {
        full: Full,
    },
    DeleteMirror {
        slot: MachineName,
        #[serde(skip_serializing_if = "Option::is_none")]
        confirm: Option<String>,
    },
    /// `--if-old-copy`: a kind of its own, so a Cloud from before it refuses the request
    /// rather than dropping the restriction and deleting a live mirror.
    DeleteOldCopy {
        slot: MachineName,
        #[serde(skip_serializing_if = "Option::is_none")]
        confirm: Option<String>,
    },
    Move {
        to: MachineName,
    },
    Release,
    Restore {
        from: MachineName,
    },
    Resize {
        maximum_bytes: ProvisionedVolumeMaximumBytes,
    },
}

#[derive(Debug, PartialEq)]
pub(crate) struct Full;

impl RunAsk {
    /// A removal's slot, its typed confirmation, and whether it is limited to an old copy.
    fn removal(&self) -> Option<(&MachineName, Option<&str>, bool)> {
        match self {
            Self::DeleteMirror { slot, confirm, .. } => Some((slot, confirm.as_deref(), false)),
            Self::DeleteOldCopy { slot, confirm, .. } => Some((slot, confirm.as_deref(), true)),
            Self::Mirror { .. }
            | Self::Sync { .. }
            | Self::Move { .. }
            | Self::Release
            | Self::Restore { .. }
            | Self::Resize { .. } => None,
        }
    }

    /// What names this run in the lines that start and end it, as in "Started the {it}".
    fn started(&self, volume: &VolumeName) -> String {
        match self {
            Self::Mirror { to, .. } => format!("Mirror of Volume {volume} onto {to}"),
            Self::Sync { .. } => format!("full Sync of Volume {volume}'s Mirror"),
            Self::DeleteMirror { slot, .. } | Self::DeleteOldCopy { slot, .. } => {
                format!("deletion of Mirror {}", MirrorName::new(volume, slot))
            }
            Self::Move { to, .. } => format!("Move of Volume {volume} onto {to}"),
            Self::Release => format!("Release of Volume {volume}"),
            Self::Restore { from, .. } => format!("Restore of Volume {volume} from {from}"),
            Self::Resize { maximum_bytes, .. } => {
                format!("resize of Volume {volume} to {maximum_bytes}")
            }
        }
    }
}

/// A Mirror as `volume mirror rm` names it: its Volume and the Server that holds it, `VOLUME-SERVER`.
#[derive(Debug, PartialEq)]
pub(crate) struct MirrorName {
    pub(crate) volume: VolumeName,
    pub(crate) slot: MachineName,
}

impl MirrorName {
    fn new(volume: &VolumeName, slot: &MachineName) -> Self {
        Self {
            volume: volume.clone(),
            slot: slot.clone(),
        }
    }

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
        Ok(Self::new(volume, &slot))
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
                "Mirror {text} could belong to more than one Volume here; delete it from the dashboard's Volume page."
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

/// An older Cloud's refusal of `--if-old-copy`: its body schema knows no `delete_old_copy`.
fn predates_if_old_copy(ask: &RunAsk, error: &StoreCallError) -> Option<Error> {
    let RunAsk::DeleteOldCopy { .. } = ask else {
        return None;
    };
    let StoreCallError::Refused(refusal) = error else {
        return None;
    };
    (refusal.code == RpcErrorCode::InvalidArgument).then(|| {
        Error::coded(
            RpcErrorCode::Unsupported,
            format!(
                "This Ployz Cloud predates --if-old-copy, so nothing was deleted ({}). Update Ployz Cloud to delete only an old copy.",
                refusal.message
            ),
        )
    })
}

impl Serialize for Full {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(true)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct OneRun {
    pub(crate) run: VolumeRun,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Runs {
    pub(crate) runs: Vec<VolumeRun>,
}

/// Have Cloud start `request` on Volume `volume`, carrying `approval` once Cloud asked.
pub(crate) async fn start(
    credential: &Credential,
    volume: &VolumeId,
    request: &RunRequest,
    approval: Option<&str>,
) -> Result<VolumeRun, StoreCallError> {
    let body = serde_json::to_value(request)
        .map_err(|error| crate::cloud::login::LoginError::Reply(error.to_string()))?;
    let started: OneRun = cloud::account::cli_answer(
        credential,
        Method::POST,
        &format!("volumes/{volume}/runs"),
        &body,
        approval,
    )
    .await?;
    Ok(started.run)
}

/// Volume `volume`'s runs in Environment `environment`, newest first.
pub(crate) async fn list(
    credential: &Credential,
    volume: &VolumeId,
    environment: &EnvironmentId,
) -> Result<Vec<VolumeRun>, StoreCallError> {
    let runs: Runs = cloud::account::refusable(
        credential,
        Method::GET,
        &format!("volumes/{volume}/runs?environment={environment}"),
        None,
    )
    .await?;
    Ok(runs.runs)
}

/// Run `id` as Cloud has it now.
pub(crate) async fn get(
    credential: &Credential,
    id: &VolumeRunId,
) -> Result<VolumeRun, StoreCallError> {
    let one: OneRun =
        cloud::account::refusable(credential, Method::GET, &format!("volume-runs/{id}"), None)
            .await?;
    Ok(one.run)
}

/// Follow `run` until it ends, saying each state it moves to and each step Cloud notes on it.
/// It has no deadline: Cloud ends every run, marking one nobody finished as lost.
pub(crate) async fn settle(
    credential: &Credential,
    mut run: VolumeRun,
    pacing: Pacing,
) -> Result<VolumeRun, StoreCallError> {
    while !run.state.ended() {
        tokio::time::sleep(pacing.poll).await;
        let now = get(credential, &run.id).await?;
        for line in news(&run, &now) {
            crate::ui::note(format_args!("{line}"));
        }
        run = now;
    }
    Ok(run)
}

/// What a wait says when a running run moves on from `said` to `now`. An ended run says
/// nothing here: the command's last line reports it.
fn news(said: &VolumeRun, now: &VolumeRun) -> Vec<String> {
    let mut lines = Vec::new();
    if now.state.ended() {
        return lines;
    }
    if now.state != said.state {
        lines.push(format!("Run {} is {}.", now.id, store::word(&now.state)));
    }
    if let Some(message) = &now.message
        && now.message != said.message
    {
        lines.push(format!("{message}."));
    }
    lines
}

pub(super) fn wait_flag() -> clap::Arg {
    switch("wait", None).help("Wait for the run to end; it fails unless the run is done")
}

pub(crate) fn mirror_command(command: Command) -> Command {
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
    .arg(wait_flag())
}

pub(crate) fn remove_mirror_command(command: Command) -> Command {
    store::scoped(command.about("Delete a Volume's Mirror"))
        .arg(
            positional("mirror", true)
                .value_name("VOLUME-SERVER")
                .help("The Mirror, named by its Volume and Server, like data-web-2; or the Volume, with --on"),
        )
        .arg(
            value("on", None)
                .value_name("SERVER")
                .help("The Server that holds the Mirror"),
        )
        .arg(
            value("confirm", None)
                .value_name("VOLUME")
                .help("The Volume's name, to delete a Mirror that is its only copy left"),
        )
        .arg(switch("if-old-copy", None).help(
            "Delete it only while it is an old copy a move left; refused once it is the live Mirror",
        ))
        .arg(crate::cli::yes("Delete without asking"))
        .arg(wait_flag())
}

pub(crate) fn sync_command(command: Command) -> Command {
    store::scoped(command
            .about("Hand a Volume's Mirror what changed since its last pull (Ployz Cloud); the dashboard's Volume page follows the download"),
    )
    .arg(positional("volume", true).help("Volume name"))
    .arg(switch("full", None).help("Copy everything again as a run, for a Mirror that fell behind for good"))
    .arg(wait_flag().requires("full"))
}

pub(crate) fn move_command(command: Command) -> Command {
    store::scoped(command
            .about("Move a Volume and its Service onto another Server (Ployz Cloud); the Service stops for the last copy"),
    )
    .arg(positional("volume", true).help("Volume name"))
    .arg(
        value("to", None)
            .value_name("SERVER")
            .required(true)
            .help("The Server the Volume moves to; a Move that stopped continues when asked again"),
    )
    .arg(wait_flag())
}

pub(crate) fn release_command(command: Command) -> Command {
    store::scoped(command
            .about("Stop what runs on a Volume and start its Service again where it was; a Move past its handover finishes there (Ployz Cloud)"),
    )
    .arg(positional("volume", true).help("Volume name"))
    .arg(crate::cli::yes("Release without asking"))
    .arg(wait_flag())
}

pub(crate) fn restore_command(command: Command) -> Command {
    store::scoped(
        command.about("Make a Server's copy of a Volume its writer when no Server holds one"),
    )
    .arg(positional("volume", true).help("Volume name"))
    .arg(
        value("from", None)
            .value_name("SERVER")
            .required(true)
            .help("The Server whose copy becomes the writer; it must hold the Volume's only copy"),
    )
    .arg(crate::cli::yes("Restore without asking"))
    .arg(wait_flag())
}

pub(crate) fn runs_command(command: Command) -> Command {
    store::scoped(command.about("List a Volume's runs, or show one (Ployz Cloud)"))
        .arg(positional("volume", true).help("Volume name"))
        .arg(positional("run", false).help("A run ID, to show that run"))
}

pub(super) fn cloud(backend: &Backend) -> Result<(&tokio::runtime::Runtime, &Credential), Error> {
    match backend {
        Backend::Cloud(runtime, credential) => Ok((runtime, credential)),
        Backend::Local(..) => Err(Error::coded(
            RpcErrorCode::Unsupported,
            "Volume runs need Ployz Cloud; without it, Volumes stay on the Server that has them.",
        )),
    }
}

/// A Volume found in the Environment a command names.
struct Located {
    volume_id: VolumeId,
    environment: EnvironmentSummary,
}

fn located(
    store: &store::Store<'_>,
    matches: &ArgMatches,
    name: &VolumeName,
) -> Result<Located, Error> {
    let view = store.read(&VolumeQuery {
        environment: store::environment(matches)?,
        volume: name.clone(),
    })?;
    Ok(Located {
        volume_id: view.volume.volume.id,
        environment: view.environment,
    })
}

pub(crate) fn mirror(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    let to = server_name(matches, "to")?;
    if let Backend::Local(..) = store::store(root)?.backend() {
        return super::mirror::add(root, out, &to);
    }
    start_located(root, out, &volume, RunAsk::Mirror { to })
}

pub(crate) fn sync(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    if !matches.get_flag("full") {
        return hand_off(root, out, &volume);
    }
    start_located(root, out, &volume, RunAsk::Sync { full: Full })
}

/// Ask Cloud to start `ask` on `volume` of the Environment the command names.
fn start_located(
    root: &ArgMatches,
    out: crate::ui::Answer,
    volume: &VolumeName,
    ask: RunAsk,
) -> Result<crate::ui::Done, Error> {
    let store = store::store(root)?;
    cloud(store.backend())?;
    let found = located(&store, leaf_matches(root), volume)?;
    request(root, out, &store, volume, found, ask)
}

/// What `POST volumes/{id}/sync` asks for.
#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct SyncRequest {
    pub(crate) environment: RunEnvironment,
}

/// What the Mirror sync did, one line per Mirror.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Synced {
    pub(crate) lines: Vec<String>,
}

/// Have Cloud hand Volume `volume`'s Mirror its next pull. It answers once the Mirror has it,
/// without waiting for the download.
pub(crate) async fn sync_mirror(
    credential: &Credential,
    volume: &VolumeId,
    request: &SyncRequest,
) -> Result<Synced, StoreCallError> {
    let body = serde_json::to_value(request)
        .map_err(|error| crate::cloud::login::LoginError::Reply(error.to_string()))?;
    cloud::account::refusable_operation(
        credential,
        Method::POST,
        &format!("volumes/{volume}/sync"),
        Some(&body),
    )
    .await
}

fn hand_off(
    root: &ArgMatches,
    out: crate::ui::Answer,
    volume: &VolumeName,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let (runtime, credential) = cloud(store.backend())?;
    let found = located(&store, matches, volume)?;
    let asked = SyncRequest {
        environment: RunEnvironment {
            project: found.environment.project,
            environment: found.environment.name,
        },
    };
    let synced = runtime
        .block_on(sync_mirror(credential, &found.volume_id, &asked))
        .map_err(|error| store.fail(error))?;
    out.reply(&Next::new(&synced, None), || {
        for line in &synced.lines {
            crate::ui::stream(format_args!("{line}"));
        }
    })
}

pub(crate) fn move_volume(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    let to = server_name(matches, "to")?;
    start_located(root, out, &volume, RunAsk::Move { to })
}

pub(crate) fn release(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    let store = store::store(root)?;
    cloud(store.backend())?;
    let found = located(&store, matches, &volume)?;
    request(root, out, &store, &volume, found, RunAsk::Release)
}

pub(crate) fn restore(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    let from = server_name(matches, "from")?;
    let store = store::store(root)?;
    if let Backend::Local(..) = store.backend() {
        let found = located(&store, matches, &volume)?;
        return super::restore::standalone(
            root,
            out,
            &store,
            &volume,
            &found.volume_id,
            &found.environment,
            &from,
        );
    }
    cloud(store.backend())?;
    let found = located(&store, matches, &volume)?;
    request(root, out, &store, &volume, found, RunAsk::Restore { from })
}

/// `volume set NAME --size N` on a deployed Volume: Cloud sets every copy's size, then records
/// it. Without Cloud the refusal names the resize and the limit the Volume keeps.
pub(crate) fn resize(
    root: &ArgMatches,
    out: crate::ui::Answer,
    store: &store::Store<'_>,
    view: &VolumeView,
    maximum_bytes: ProvisionedVolumeMaximumBytes,
) -> Result<crate::ui::Done, Error> {
    let volume = &view.volume.volume.name;
    if let (Backend::Local(..), Some(kept)) = (store.backend(), view.volume.recorded_storage) {
        return Err(Error::coded(
            RpcErrorCode::Unsupported,
            format!(
                "Resizing deployed Volume {volume} needs Ployz Cloud; without it, {volume} keeps its {kept} limit."
            ),
        ));
    }
    let volume_id = &view.volume.volume.id;
    let found = Located {
        volume_id: volume_id.clone(),
        environment: view.environment.clone(),
    };
    request(
        root,
        out,
        store,
        volume,
        found,
        RunAsk::Resize { maximum_bytes },
    )
}

pub(crate) fn remove_mirror(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let mirror = super::super::required(matches, "mirror")?;
    let confirm = matches.get_one::<String>("confirm").cloned();
    let if_old_copy = matches.get_flag("if-old-copy");
    let store = store::store(root)?;
    let listed = store.read(&VolumesQuery {
        environment: store::environment(matches)?,
    })?;
    let names: Vec<VolumeName> = listed
        .volumes
        .iter()
        .map(|listing| listing.volume.name.clone())
        .collect();
    let MirrorName { volume, slot } = MirrorName::named(
        &names,
        &mirror,
        matches.get_one::<String>("on").map(String::as_str),
    )?;
    if let Backend::Local(..) = store.backend() {
        return super::mirror::remove(root, out, &volume, &slot);
    }
    cloud(store.backend())?;
    let found = located(&store, matches, &volume)?;
    let ask = if if_old_copy {
        RunAsk::DeleteOldCopy { slot, confirm }
    } else {
        RunAsk::DeleteMirror { slot, confirm }
    };
    request(root, out, &store, &volume, found, ask)
}

/// Start `ask` on the Volume `found`, saying what started it by `ask.started`.
fn request(
    root: &ArgMatches,
    out: crate::ui::Answer,
    store: &store::Store<'_>,
    volume: &VolumeName,
    found: Located,
    ask: RunAsk,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (runtime, credential) = cloud(store.backend())?;
    let started = ask.started(volume);
    let asked = RunRequest {
        environment: RunEnvironment {
            project: found.environment.project,
            environment: found.environment.name,
        },
        ask,
    };
    let run = crate::yes::answered(matches, &store.again(), |approval| {
        runtime.block_on(start(credential, &found.volume_id, &asked, approval))
    });
    let run = match run {
        Ok(run) => run,
        Err(error) => {
            return Err(predates_if_old_copy(&asked.ask, &error)
                .unwrap_or_else(|| refused(store, error, &asked.ask, volume)));
        }
    };
    let follow = store::next(
        matches,
        &["volume", "runs", volume.as_str(), run.id.as_str()],
    );
    if !matches.get_flag("wait") {
        let started_run = Started { run: &run };
        let followed = Next::new(&started_run, Some(follow));
        return out.reply(&followed, || {
            crate::ui::stream(format_args!("Started the {started}: run {}.", run.id));
            followed.say();
        });
    }
    crate::ui::note(format_args!(
        "Started the {started}: run {}. Waiting for it to end.",
        run.id
    ));
    let run = runtime
        .block_on(settle(credential, run, Pacing::default()))
        .map_err(|error| store.fail(error))?;
    ended(out, &run, &started, follow)
}

/// A run as `ployz volume` prints it.
#[derive(Serialize)]
pub(super) struct Started<'a> {
    pub(super) run: &'a VolumeRun,
}

pub(super) fn ended(
    out: crate::ui::Answer,
    run: &VolumeRun,
    started: &str,
    follow: String,
) -> Result<crate::ui::Done, Error> {
    if run.state == MaybeKnown::Known(VolumeRunState::Done) {
        return out.reply(&Started { run }, || {
            crate::ui::stream(format_args!("The {started} is done: run {}.", run.id));
            if let Some(message) = &run.message {
                crate::ui::stream(format_args!("{message}."));
            }
        });
    }
    let why = run.message.as_deref().unwrap_or("Cloud gave no reason");
    let code = match run.state {
        MaybeKnown::Known(VolumeRunState::Lost | VolumeRunState::NotStarted) => {
            RpcErrorCode::Unavailable
        }
        MaybeKnown::Known(
            VolumeRunState::Requested
            | VolumeRunState::Running
            | VolumeRunState::Done
            | VolumeRunState::Failed
            | VolumeRunState::Cancelled
            | VolumeRunState::Yielded,
        )
        | MaybeKnown::Unknown(_) => RpcErrorCode::Conflict,
    };
    Err(Error::detailed(
        code,
        format!("The {started} {}: {why}", ended_word(&run.state)),
        serde_json::json!({ "run": run }),
    )
    .hint(Hint::Inspect(follow)))
}

fn ended_word(state: &MaybeKnown<VolumeRunState>) -> String {
    match state {
        MaybeKnown::Known(VolumeRunState::Cancelled) => "was cancelled".to_owned(),
        MaybeKnown::Known(VolumeRunState::Lost) => "was lost".to_owned(),
        MaybeKnown::Known(VolumeRunState::NotStarted) => "never started".to_owned(),
        MaybeKnown::Known(VolumeRunState::Yielded) => "gave way to a Deploy".to_owned(),
        MaybeKnown::Known(
            VolumeRunState::Requested
            | VolumeRunState::Running
            | VolumeRunState::Done
            | VolumeRunState::Failed,
        ) => "failed".to_owned(),
        MaybeKnown::Unknown(_) => format!("is {}", store::word(state)),
    }
}

fn refused(
    store: &store::Store<'_>,
    error: StoreCallError,
    ask: &RunAsk,
    volume: &VolumeName,
) -> Error {
    let confirm = matches!(&error, StoreCallError::Refused(refusal) if refusal.code == RpcErrorCode::ConfirmationRequired);
    let failure = store.fail(error);
    if let Some((_, None, _)) = ask.removal()
        && confirm
    {
        return failure.hint(store.again().set("confirm", volume.as_str()));
    }
    failure
}

pub(crate) fn runs(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = store::volume_name(matches, "volume")?;
    let wanted = matches
        .get_one::<String>("run")
        .map(|id| VolumeRunId::parse(id))
        .transpose()?;
    let store = store::store(root)?;
    let (runtime, credential) = cloud(store.backend())?;
    let found = located(&store, matches, &volume)?;
    if let Some(id) = wanted {
        let run = runtime
            .block_on(get(credential, &id))
            .map_err(|error| store.fail(error))?;
        if run.volume_id != found.volume_id {
            return Err(
                Error::not_found(format!("Volume {volume} has no run {id}.")).hint(Hint::Inspect(
                    store::next(matches, &["volume", "runs", volume.as_str()]),
                )),
            );
        }
        return out.fields(&OneRun { run: run.clone() }, &record(&run));
    }
    let runs = runtime
        .block_on(list(credential, &found.volume_id, &found.environment.id))
        .map_err(|error| store.fail(error))?;
    let mut table = Table::new(
        ["RUN", "KIND", "STATE", "ASKED", "STARTED", "MESSAGE"],
        format!("Volume {volume} has no runs yet."),
    );
    for run in &runs {
        table.row([
            Cell::from(run.id.to_string()),
            Cell::from(store::word(&run.kind)),
            Cell::status(store::word(&run.state), run.state.tone()),
            Cell::from(asked(&run.args)),
            Cell::from(run.created_at.clone()),
            Cell::from(run.message.clone().unwrap_or_default()),
        ]);
    }
    out.list(&Runs { runs }, &table)
}

fn record(run: &VolumeRun) -> Fields {
    let mut record = Fields::new()
        .field("run", &run.id)
        .field("volume", &run.volume_name)
        .field("kind", store::word(&run.kind))
        .field("state", store::word(&run.state));
    let asked = asked(&run.args);
    if !asked.is_empty() {
        record.push("asked", asked);
    }
    if run.orphan {
        record.push("started by", "Ployz Cloud, for a Volume no config holds");
    }
    if let Some(message) = &run.message {
        record.push(if run.state.ended() { "message" } else { "now" }, message);
    }
    record.push("started", &run.created_at);
    if let Some(finished) = &run.finished_at {
        record.push("ended", finished);
    }
    record
}

fn asked(args: &VolumeRunArgs) -> String {
    let mut words = Vec::new();
    if let Some(to) = &args.to {
        words.push(format!("to {to}"));
    }
    if args.full == Some(true) {
        words.push("full".to_owned());
    }
    if let Some(slot) = &args.slot {
        words.push(format!("on {slot}"));
    }
    if args.confirmed_name.is_some() {
        words.push("confirmed".to_owned());
    }
    if let Some(from) = &args.from {
        words.push(format!("from {from}"));
    }
    if let Some(maximum_bytes) = &args.maximum_bytes {
        words.push(format!("to {maximum_bytes}"));
    }
    words.join(", ")
}

fn server_name(matches: &ArgMatches, arg: &str) -> Result<MachineName, Error> {
    MachineName::parse(super::super::required(matches, arg)?)
        .map_err(|_| Error::usage("Expected a Server name, as `ployz server ls` shows it"))
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
