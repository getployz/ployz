use crate::cluster::ClientExt as _;
use std::path::PathBuf;

use chrono::DateTime;
use clap::{ArgAction, ArgMatches, Command, parser::ValueSource};
use ployz_core::authority::{
    SignerKey, Timestamp, TrashAction, TrashApproval, TrashIntoApproval, TrashIntoTerms, TrashTerms,
};
use ployz_core::{
    BirthNonce, ContainerAction, DockerVolumeName, EmptyTrashRequest, EnvironmentValues, Hint,
    ListTrashRequest, MachineId, MachineLayout, ProvisionedVolumeMaximumBytes, Replace,
    RestoreTrashRequest, RpcErrorCode, SealingPublicKey, ServiceObservation, TrashEmptied,
    TrashEntry, TrashId, TrashList, TrashPlace, TrashRestore, TrashRestored, TrashRestoredInto,
    UnreadableTrash, VolumeBirth, op,
};
use ployz_store::{NamespacesQuery, OwnedNamespace};
use serde::Deserialize;
use serde_json::json;

use super::restore::copies;
use crate::cli::{Rerun, base, config_path, positional};
use crate::cloud;
use crate::cloud::account::Credential;
use crate::cloud::login::CredentialStore;
use crate::cluster::{Call, Deadline};
use crate::connect::{Client, TARGET_RPC_TIMEOUT};
use crate::device::DeviceSigning;
use crate::handlers::shared::disk::size;
use crate::handlers::{Error, leaf_matches, runtime, store};
use crate::sdk::TrashRestores;
use crate::ui::{Cell, Table};

pub(in crate::handlers) fn group(command: Command) -> Command {
    base(command, "List, restore and empty a Server's Trash")
}

pub(in crate::handlers) fn list_command(command: Command) -> Command {
    base(
        command,
        "List the deleted Volume data a Server keeps for 7 days",
    )
    .arg(server_arg())
}

pub(in crate::handlers) fn restore_command(command: Command) -> Command {
    store::scoped(base(
        command,
        "Put deleted Volume data back from a Server's Trash",
    ))
    .arg(id_arg(true).help("Trash entry ID, from ployz volume trash ls"))
    .arg(
        clap::Arg::new("into")
            .long("into")
            .value_name("NAME")
            .conflicts_with_all(["replace", "even-with-data"])
            .help("Restore this Trash entry as a new Volume in an Environment"),
    )
    .arg(
        clap::Arg::new("replace")
            .long("replace")
            .action(ArgAction::SetTrue)
            .help(
                "Put it back in place of the Volume's copy on that Server, which goes to its Trash",
            ),
    )
    .arg(
        clap::Arg::new("even-with-data")
            .long("even-with-data")
            .action(ArgAction::SetTrue)
            .requires("replace")
            .help("With --replace, replace a copy that holds data of its own too"),
    )
    .arg(server_arg())
}

pub(in crate::handlers) fn empty_command(command: Command) -> Command {
    base(command, "Delete data in a Server's Trash for good")
        .arg(
            id_arg(false)
                .num_args(0..)
                .action(ArgAction::Append)
                .help("Trash entry IDs; with none, every entry"),
        )
        .arg(
            clap::Arg::new("keep-restoring")
                .long("keep-restoring")
                .action(ArgAction::SetTrue)
                .help("Keep entries being restored, even when named")
                .conflicts_with("server"),
        )
        .arg(server_arg())
}

fn server_arg() -> clap::Arg {
    clap::Arg::new("server")
        .long("server")
        .value_name("NAME")
        .conflicts_with_all(["connect", "context"])
        .help("Reach this Server through Ployz Cloud, with no SSH")
}

fn id_arg(required: bool) -> clap::Arg {
    positional("id", required)
        .value_name("ID")
        .value_parser(|id: &str| TrashId::parse(id).map_err(|error| error.to_string()))
}

struct Server {
    reach: Reach,
    id: MachineId,
    name: String,
}

enum Reach {
    Socket(Client),
    Cloud(Box<Cloud>),
}

struct Cloud {
    credential: Credential,
    config: PathBuf,
    cluster: Option<SealingPublicKey>,
    trash: TrashList,
}

#[derive(Deserialize)]
struct Listed {
    server: String,
    machine: MachineId,
    cluster: Option<SealingPublicKey>,
    trash: TrashList,
}

pub(in crate::handlers) fn list(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let (server, trash) = runtime()?.block_on(async {
        let server = connect(root).await?;
        let trash = read(&server).await?;
        Ok::<_, Error>((server, trash))
    })?;
    let mut table = Table::new(
        [
            "SERVER", "ID", "VOLUME", "COPY", "SIZE", "DELETED", "EXPIRES",
        ],
        if trash.unreadable.is_empty() {
            format!("{}'s Trash is empty.", server.name)
        } else {
            format!("{}'s Trash holds nothing Ployz can read.", server.name)
        },
    );
    for entry in &trash.entries {
        table.row([
            Cell::from(server.name.clone()),
            Cell::from(entry.id.to_string()),
            Cell::from(entry.name.to_string()),
            Cell::from(copy(entry)),
            Cell::from(size(entry.used_bytes)),
            Cell::from(date(entry.trashed_at)),
            Cell::from(date(entry.expires_at)),
        ]);
    }
    // Warned before the result, so `--json` lists them under `warnings`.
    let unread = unreadable(&server.name, &trash.unreadable);
    let done = out.list(&json!({ "server": server.name, "trash": trash }), &table)?;
    unread.map(|()| done)
}

pub(in crate::handlers) fn restore(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let id = *matches
        .get_one::<TrashId>("id")
        .ok_or_else(|| Error::usage("ID is required"))?;
    if matches.contains_id("into") {
        return restore_into(root, matches, id, out);
    }
    if matches.value_source("project") == Some(ValueSource::CommandLine)
        || matches.value_source("env") == Some(ValueSource::CommandLine)
    {
        return Err(Error::usage("--project and --env only apply with --into."));
    }
    let replace = matches.get_flag("replace").then(|| {
        if matches.get_flag("even-with-data") {
            Replace::Any
        } else {
            Replace::Empty
        }
    });
    let (server, restored) = runtime()?.block_on(async {
        let server = connect(root).await?;
        let restored = match replace {
            None => restore_on(root, &server, id, None).await?,
            Some(replace) => restore_replacing(root, &server, id, replace).await?,
        };
        Ok::<_, Error>((server, restored))
    })?;
    let (note, next) = match restored.place {
        TrashPlace::Root if replace.is_none() => volume_next(root, &restored.name),
        TrashPlace::Root | TrashPlace::Slot | TrashPlace::Copy => (None, Vec::new()),
    };
    out.reply(
        &json!({ "server": server.name, "restored": restored, "next": next }),
        || {
            crate::ui::stream(match restored.place {
                TrashPlace::Root if restored.replaced.is_some() => format!(
                    "Restored {} on {} in place of its copy there.",
                    restored.name, server.name
                ),
                TrashPlace::Root => format!(
                    "Restored {} on {}. No service mounts it yet.",
                    restored.name, server.name
                ),
                TrashPlace::Slot | TrashPlace::Copy => format!(
                    "Restored {} on {} as an old copy.",
                    restored.name, server.name
                ),
            });
            if let Some(replaced) = restored.replaced {
                crate::ui::note(format_args!(
                    "The copy it replaced is in {}'s Trash as {replaced} for 7 days.",
                    server.name
                ));
            }
            if let Some(note) = &note {
                crate::ui::note(note);
            }
            for next in &next {
                crate::ui::hint(&Hint::Next(next.clone()));
            }
        },
    )
    .map_err(Into::into)
}

const DEFAULT_RESTORE_BOUND_BYTES: u64 = 5_000_000_000;
const MIN_RESTORE_BOUND_BYTES: u64 = 1_000_000;

#[derive(Deserialize)]
struct RestoredIntoOutput {
    restored: TrashRestoredInto,
}

fn restore_trash_bound(entry: &TrashEntry) -> Result<ProvisionedVolumeMaximumBytes, Error> {
    let base = entry
        .bound_bytes
        .unwrap_or_else(|| entry.used_bytes.max(DEFAULT_RESTORE_BOUND_BYTES));
    let bytes = base.max(entry.used_bytes).max(MIN_RESTORE_BOUND_BYTES);
    ProvisionedVolumeMaximumBytes::try_from(bytes).map_err(Error::command)
}

fn restore_into_next(
    project: &ployz_store::ProjectName,
    environment: &ployz_store::EnvironmentName,
    volume: &ployz_store::VolumeName,
) -> Vec<String> {
    let scope = format!(
        "--project {} --env {}",
        shell_words::quote(project.as_str()),
        shell_words::quote(environment.as_str()),
    );
    vec![
        format!("ployz set SERVICE.mounts.{volume}=/path {scope}"),
        format!("ployz deploy {scope}"),
    ]
}

fn restore_into(
    root: &ArgMatches,
    matches: &ArgMatches,
    id: TrashId,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let into_name = store::volume_name(matches, "into")?;
    let server_name = matches
        .get_one::<String>("server")
        .ok_or_else(|| Error::usage("--into restores through Ployz Cloud; pass --server NAME."))?;
    let environment = store::environment(matches)?;
    let store = store::store(root)?;
    let runtime = runtime()?;
    let server = runtime.block_on(through_cloud(root, server_name))?;
    let Reach::Cloud(cloud) = &server.reach else {
        unreachable!("through_cloud always returns Reach::Cloud");
    };
    let entry = cloud
        .trash
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| {
            Error::not_found(format!("{}'s Trash holds no entry {id}.", server.name)).hint(
                Hint::Inspect(format!(
                    "ployz volume trash ls --server {}",
                    shell_words::quote(&server.name)
                )),
            )
        })?;
    let cluster = cloud.cluster.ok_or_else(|| {
        Error::unavailable("Couldn't read your cluster's key. Try again. Nothing was restored.")
    })?;
    let signing = cloud.signing("Nothing was restored.")?;
    let bound = restore_trash_bound(entry)?;
    let at = Timestamp::from_millis(
        u64::try_from(entry.trashed_at.max(0))
            .unwrap_or(0)
            .saturating_mul(1000),
    )
    .map_err(Error::command)?;
    let entry_name = entry.name.to_string();
    let (made_at, nonce) = (
        Timestamp::now(),
        BirthNonce::from_bytes(*uuid::Uuid::new_v4().as_bytes()),
    );
    let staged = store.write(&ployz_store::RestoreTrash {
        id: ployz_store::VolumeId::parse(store::mint())?,
        environment,
        name: into_name.clone(),
        trash_id: id,
        machine: server.id,
        source_name: entry_name.clone(),
        bound,
        at,
        made_at,
        nonce,
    })?;
    let signed_approval = (|| -> Result<String, Error> {
        if staged.birth
            != (VolumeBirth {
                namespace: staged.namespace.clone(),
                name: into_name.to_string(),
                made_at,
                nonce,
                adopts: None,
                first_on: Some(server.id),
                restored: true,
            })
        {
            return Err(Error::conflict(format!(
                "The Store staged {into_name} as another Volume than this computer asked for, so this CLI won't sign it."
            )));
        }
        let approval = TrashIntoApproval::drafted(&TrashIntoTerms {
            cluster,
            machine: server.id,
            id,
            namespace: staged.namespace.clone(),
            into: staged.into.clone(),
            birth: staged.birth.clone(),
            issued_at: Timestamp::now(),
            signer: SignerKey::Device(signing.device_key()),
        });
        serde_json::to_string(&signing.sign(&approval)?).map_err(Error::command)
    })();
    let discard_staged = || {
        if let Ok(path) =
            ployz_store::SettingPath::parse(&format!("volumes.{}", staged.volume.name))
        {
            let _ = store.try_write(&ployz_store::Discard {
                paths: Vec::new(),
                environment: ployz_store::EnvironmentRef {
                    project: Some(staged.environment.project.clone()),
                    environment: Some(staged.environment.name.clone()),
                },
                target: None,
                path: Some(path),
                version: None,
            });
        }
    };
    let approval_json = match signed_approval {
        Ok(json) => json,
        Err(error) => {
            discard_staged();
            return Err(error);
        }
    };
    let key = uuid::Uuid::new_v4().to_string();
    let ran = runtime
        .block_on(crate::published::run_on(
            &cloud.credential,
            "server_trash_restore_into",
            json!({
                "machine": server.id,
                "project": staged.environment.project,
                "environment": staged.environment.name,
                "bound": bound.get(),
                "approval": approval_json,
            }),
            cloud::http::Carried::key(&key),
        ))
        .map_err(|error| {
            let error: Error = error.into();
            if !matches!(
                error.report().code,
                RpcErrorCode::Unavailable | RpcErrorCode::Internal | RpcErrorCode::Unknown(_)
            ) {
                discard_staged();
            }
            error
        })?;
    let RestoredIntoOutput { restored } =
        serde_json::from_value(ran.output).map_err(|_| unread())?;
    let next = restore_into_next(
        &staged.environment.project,
        &staged.environment.name,
        &staged.volume.name,
    );
    out.reply(
        &json!({
            "server": server.name,
            "restored": restored,
            "volume": staged.volume,
            "environment": staged.environment,
            "next": next,
        }),
        || {
            crate::ui::stream(format!(
                "Restored {} from {} into {}/{} as {}. No service mounts it yet.",
                entry_name,
                server.name,
                staged.environment.project,
                staged.environment.name,
                staged.volume.name,
            ));
            for next in &next {
                crate::ui::hint(&Hint::Next(next.clone()));
            }
        },
    )
    .map_err(Into::into)
}

async fn restore_on(
    root: &ArgMatches,
    server: &Server,
    id: TrashId,
    replace: Option<Replace>,
) -> Result<TrashRestored, Error> {
    match &server.reach {
        Reach::Socket(client) => restore_here(root, server, client, id, replace).await,
        Reach::Cloud(cloud) => restore_through(root, cloud, server, id, replace).await,
    }
}

async fn restore_replacing(
    root: &ArgMatches,
    server: &Server,
    id: TrashId,
    replace: Replace,
) -> Result<TrashRestored, Error> {
    let name = match &server.reach {
        Reach::Socket(_) => read(server).await?,
        Reach::Cloud(cloud) => cloud.trash.clone(),
    }
    .entries
    .into_iter()
    .find(|entry| entry.id == id && entry.place == TrashPlace::Root)
    .map(|entry| entry.name)
    .ok_or_else(|| {
        Error::not_found(format!(
            "{}'s Trash holds no deleted Volume {id} to put back.",
            server.name
        ))
        .hint(Hint::Inspect("ployz volume trash ls".to_owned()))
    })?;
    let mut control = match &server.reach {
        Reach::Socket(client) => client.clone(),
        Reach::Cloud(_) => crate::handlers::route::connect(leaf_matches(root), None).await?,
    };
    let held = running_on(&mut control, server.id, &name).await?;
    let mut stopping = Vec::new();
    for service in &held {
        stopping.push(service.clone());
        if let Err(error) = change(
            &control,
            server,
            std::slice::from_ref(service),
            ContainerAction::Stop,
        )
        .await
        {
            if let Err(start) = change(&control, server, &stopping, ContainerAction::Start).await {
                crate::ui::warn(start.report().message);
            }
            return Err(error);
        }
    }
    let restored = restore_on(root, server, id, Some(replace)).await;
    let started = change(&control, server, &held, ContainerAction::Start).await;
    match (restored, started) {
        (Ok(restored), Ok(())) => Ok(restored),
        (Ok(restored), Err(start)) => {
            crate::ui::warn(start.report().message);
            Ok(restored)
        }
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(start)) => {
            crate::ui::warn(start.report().message);
            Err(error)
        }
    }
}

async fn running_on(
    client: &mut Client,
    machine: MachineId,
    name: &DockerVolumeName,
) -> Result<Vec<ServiceObservation>, Error> {
    let machines = client.machines().await?;
    let live = client
        .live_services_from(&machines, EnvironmentValues::Redacted)
        .await?;
    Ok(live
        .services()
        .into_iter()
        .filter_map(|service| {
            let containers: Vec<_> = service
                .containers
                .iter()
                .filter(|container| {
                    let observed = container.as_observation();
                    observed.machine_id == machine
                        && observed.runtime.is_running()
                        && observed
                            .resolved_spec
                            .volume_graph()
                            .mounted_volumes()
                            .any(|volume| volume.source.docker_volume_name() == Some(name))
                })
                .cloned()
                .collect();
            (!containers.is_empty()).then(|| ServiceObservation {
                containers,
                hook_containers: Vec::new(),
                ..service
            })
        })
        .collect())
}

async fn change(
    client: &Client,
    server: &Server,
    services: &[ServiceObservation],
    action: ContainerAction,
) -> Result<(), Error> {
    let cancellation = tokio_util::sync::CancellationToken::new();
    let mut failed = None;
    for service in services {
        let outcomes = client
            .clone()
            .change_observed_service(service, action, None, None, &cancellation)
            .await;
        if let Some(failure) = outcomes.failures.into_iter().next() {
            let error = Error::from(failure.error.error).context(format!(
                "Couldn't {action} {} on {}.",
                service.identity, server.name
            ));
            if action == ContainerAction::Stop {
                return Err(error);
            }
            if let Some(earlier) = failed.replace(error) {
                crate::ui::warn(earlier.report().message);
            }
            continue;
        }
        crate::ui::stream(format_args!(
            "{} {} on {}.",
            match action {
                ContainerAction::Stop => "Stopped",
                ContainerAction::Start => "Started",
                ContainerAction::Restart => "Restarted",
                ContainerAction::Remove => "Removed",
            },
            service.identity,
            server.name
        ));
    }
    failed.map_or(Ok(()), Err)
}

async fn restore_here(
    root: &ArgMatches,
    server: &Server,
    client: &Client,
    id: TrashId,
    replace: Option<Replace>,
) -> Result<TrashRestored, Error> {
    let first = restore_call(client, server, id, false, None).await?;
    match first.state {
        TrashRestore::Pinned { .. } => {
            let view = client.runtime_rows().await?;
            let seen = copies(client, &view, &first.name, true).await;
            proven(&first.name, id, server.id, replace.is_some(), &view, &seen).map_err(
                |refused| {
                    refused.context(format!(
                        "Didn't restore {id}. It stays in {}'s Trash as restoring for 7 more days.",
                        server.name
                    ))
                },
            )?;
            restore_call(client, server, id, true, replace)
                .await
                .map_err(|error| uncertain(root, server, id, error))
        }
        TrashRestore::Landed | TrashRestore::Restored { .. } => Ok(first),
    }
}

async fn restore_through(
    root: &ArgMatches,
    cloud: &Cloud,
    server: &Server,
    id: TrashId,
    replace: Option<Replace>,
) -> Result<TrashRestored, Error> {
    let approval = approve(
        cloud,
        server,
        TrashAction::of(replace),
        vec![id],
        "Nothing was restored.",
    )?;
    let key = uuid::Uuid::new_v4().to_string();
    let ran = crate::published::run_on(
        &cloud.credential,
        "server_trash_restore",
        json!({ "machine": server.id, "approval": approval }),
        cloud::http::Carried::key(&key),
    )
    .await
    .map_err(|error| unconfirmed(root, server, id, error.into()))?;
    let restores: TrashRestores = serde_json::from_value(ran.output).map_err(|_| unread())?;
    if let Some(restored) = restores
        .restored
        .into_iter()
        .find(|restored| restored.id == id)
    {
        return Ok(restored);
    }
    let (code, reason) = restores
        .failed
        .into_iter()
        .find(|failed| failed.id == id)
        .map_or_else(
            || (RpcErrorCode::Unavailable, "it didn't answer".to_owned()),
            |failed| (failed.code, failed.reason),
        );
    let refused = Error::coded(
        code,
        format!("Didn't restore {id} on {}: {reason}", server.name),
    );
    Err(unconfirmed(root, server, id, refused))
}

fn unconfirmed(root: &ArgMatches, server: &Server, id: TrashId, error: Error) -> Error {
    if matches!(
        error.report().code,
        RpcErrorCode::Unavailable | RpcErrorCode::Internal
    ) {
        uncertain(root, server, id, error)
    } else {
        error
    }
}

async fn restore_call(
    client: &Client,
    server: &Server,
    id: TrashId,
    promote: bool,
    replace: Option<Replace>,
) -> Result<TrashRestored, Error> {
    client
        .call_shared::<op::RestoreTrash>(
            RestoreTrashRequest {
                id,
                promote,
                replace,
                approval: None,
            },
            once(),
        )
        .await
        .map_err(|error| {
            let error = crate::connect::rpc_error(error);
            if error.code == RpcErrorCode::NotFound {
                Error::not_found(format!(
                    "{name}'s Trash holds no {id}, and no Volume on {name} came from that entry.",
                    name = server.name
                ))
                .hint(Hint::Inspect("ployz volume ls".to_owned()))
            } else {
                error.into()
            }
        })
}

/// A promote that failed without the Server refusing it may have committed, so it says the
/// same command finishes it: a rerun takes up a restore that happened and makes none twice.
fn uncertain(root: &ArgMatches, server: &Server, id: TrashId, error: Error) -> Error {
    match error.report().code {
        RpcErrorCode::Conflict
        | RpcErrorCode::NotFound
        | RpcErrorCode::InvalidArgument
        | RpcErrorCode::Unsupported
        | RpcErrorCode::Unauthenticated
        | RpcErrorCode::ConfirmationRequired
        | RpcErrorCode::Ambiguous => error,
        RpcErrorCode::Unavailable | RpcErrorCode::Internal | RpcErrorCode::Unknown(_) => error
            .context(format!(
                "{} didn't confirm restoring {id}, so it may have happened. Run this again to \
                 finish it; a second run changes nothing a first one did.",
                server.name
            ))
            .hint(Rerun::again(root).sudo_as_invoked()),
    }
}

/// After a deleted Volume comes back: the deployment that mounts it, the discard that keeps
/// the next deploy from deleting it again, and the save that keeps an automatic deploy from
/// doing so, in the Project and Environment that own it when a Store says which.
fn volume_next(root: &ArgMatches, name: &DockerVolumeName) -> (Option<String>, Vec<String>) {
    let owner = owner(root, name);
    let (scope, where_) = match &owner {
        Some(owned) => (
            format!(
                " --project {} --env {}",
                shell_words::quote(owned.project.as_str()),
                shell_words::quote(owned.environment.as_str())
            ),
            format!("In {}/{}", owned.project, owned.environment),
        ),
        None => (
            " --project PROJECT --env ENV".to_owned(),
            format!(
                "In the environment whose Namespace is {}",
                name.as_str()
                    .split_once('_')
                    .map_or(name.as_str(), |(namespace, _)| namespace)
            ),
        ),
    };
    let note = format!(
        "{where_}, redeploy a deployment from before the removal, then discard the removal. \
         Review it with `ployz diff` and save it before any automatic deploy runs, or that \
         deploy deletes the Volume again."
    );
    let next = vec![
        format!("ployz deployment redeploy DEPLOYMENT{scope}"),
        format!("ployz discard volumes.VOLUME{scope}"),
        format!("ployz deploy --skip-deploy{scope}"),
    ];
    (Some(note), next)
}

/// The Project and Environment whose Namespace `name` sits in, when this CLI reaches a Store.
fn owner(root: &ArgMatches, name: &DockerVolumeName) -> Option<OwnedNamespace> {
    let (namespace, _) = name.as_str().split_once('_')?;
    let store = crate::handlers::store::reachable(root).ok().flatten()?;
    store
        .try_read(&NamespacesQuery {})
        .ok()?
        .namespaces
        .into_iter()
        .find(|owned| owned.namespace.as_str() == namespace)
}

/// The IDs `trash empty` names.
fn named(root: &ArgMatches) -> Vec<TrashId> {
    leaf_matches(root)
        .get_many::<TrashId>("id")
        .into_iter()
        .flatten()
        .copied()
        .collect()
}

/// What `trash empty` sends for `ids`. With no IDs named, or with `--keep-restoring`, the
/// Server keeps any of them a restore pinned, judged under its lock.
fn empty_request(root: &ArgMatches, ids: Vec<TrashId>) -> EmptyTrashRequest {
    EmptyTrashRequest {
        bulk: named(root).is_empty() || leaf_matches(root).get_flag("keep-restoring"),
        ids,
        approval: None,
    }
}

/// What a refused `trash empty` with no IDs offers to run, rebuilt from what it parsed:
/// the entries it would have deleted, still keeping any a restore pins before the retry
/// reaches the Server.
fn empty_retry(root: &ArgMatches, ids: &[TrashId]) -> Rerun {
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let args: Vec<&str> = ["volume", "trash", "empty", "--keep-restoring"]
        .into_iter()
        .chain(ids.iter().map(String::as_str))
        .collect();
    Rerun::then(root, &args).sudo_as_invoked()
}

pub(in crate::handlers) fn empty(
    root: &ArgMatches,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let named = named(root);
    if named.is_empty()
        && let Some(name) = leaf_matches(root).get_one::<String>("server")
    {
        let name = shell_words::quote(name);
        return Err(Error::usage(
            "Through Ployz Cloud, name the entries to delete. Nothing deleted.",
        )
        .hint(Hint::Inspect(format!(
            "ployz volume trash ls --server {name}"
        )))
        .hint(Hint::Next(format!(
            "ployz volume trash empty --server {name} ID..."
        ))));
    }
    let runtime = runtime()?;
    let (server, ids, kept, restoring, shown) = runtime.block_on(async {
        let server = connect(root).await?;
        // Emptying everything leaves entries a restore pinned, so it names only the others.
        let (ids, kept, restoring, shown) = if named.is_empty() {
            let trash = read(&server).await?;
            let (restoring, ids): (Vec<&TrashEntry>, Vec<&TrashEntry>) =
                trash.entries.iter().partition(|entry| entry.restoring);
            let id = |entry: &&TrashEntry| entry.id;
            let shown = ids.iter().map(|entry| row(entry)).collect();
            (
                ids.iter().map(id).collect(),
                trash.unreadable,
                restoring.iter().map(id).collect(),
                shown,
            )
        } else {
            let shown = match &server.reach {
                Reach::Socket(_) => Vec::new(),
                Reach::Cloud(cloud) => named
                    .iter()
                    .map(|id| {
                        cloud
                            .trash
                            .entries
                            .iter()
                            .find(|entry| entry.id == *id)
                            .map_or_else(
                                || format!("  {id}  isn't in {}'s Trash", server.name),
                                row,
                            )
                    })
                    .collect(),
            };
            (named.clone(), Vec::new(), Vec::new(), shown)
        };
        Ok::<_, Error>((server, ids, kept, restoring, shown))
    })?;
    let unread = unreadable(&server.name, &kept);
    let nothing = |out: crate::ui::Answer| {
        out.reply(
            &json!({
                "server": server.name,
                "emptied": TrashEmptied {
                    restoring: restoring.clone(),
                    ..TrashEmptied::default()
                },
            }),
            || {
                crate::ui::stream(if kept.is_empty() && restoring.is_empty() {
                    format!("{}'s Trash is empty.", server.name)
                } else {
                    format!("Deleted nothing in {}'s Trash.", server.name)
                });
                for id in &restoring {
                    crate::ui::note(format_args!(
                        "{id} is being restored, so it stays in {}'s Trash.",
                        server.name
                    ));
                }
            },
        )
    };
    if ids.is_empty() {
        let done = nothing(out)?;
        return unread.map(|()| done);
    }
    if let Reach::Cloud(cloud) = &server.reach {
        cloud.signing("Nothing deleted.")?;
        if crate::ui::unasked().is_none() {
            confirm_all(&server.name, Rerun::again(root), &shown)?;
        }
    }
    if named.is_empty()
        && let Err(refused) = confirm_all(&server.name, empty_retry(root, &ids), &shown)
    {
        // With unreadable entries left, the result says nothing was deleted and the
        // refusal, with its retry naming the readable entries, ends it partial.
        if !kept.is_empty() {
            nothing(out)?;
        }
        return Err(refused);
    }
    let mut emptied = runtime.block_on(async {
        match &server.reach {
            Reach::Socket(client) => client
                .call_shared::<op::EmptyTrash>(empty_request(root, ids), once())
                .await
                .map_err(|error| Error::from(crate::connect::rpc_error(error))),
            Reach::Cloud(cloud) => empty_through(cloud, &server, ids).await,
        }
    })?;
    // The entries left out of the request stay too, beside any the Server found pinned.
    emptied.restoring.extend(restoring);
    let done = out.reply(
        &json!({ "server": server.name, "emptied": emptied }),
        || {
            crate::ui::stream(if emptied.emptied.is_empty() {
                format!("Deleted nothing in {}'s Trash.", server.name)
            } else {
                format!(
                    "Deleted {} from {}'s Trash for good.",
                    entries(emptied.emptied.len()),
                    server.name
                )
            });
            for id in &emptied.missing {
                crate::ui::note(format_args!("{id} isn't in {}'s Trash.", server.name));
            }
            for id in &emptied.restoring {
                crate::ui::note(format_args!(
                    "{id} is being restored, so it stays in {}'s Trash.",
                    server.name
                ));
            }
            for failed in &emptied.failed {
                crate::ui::warn(format!("{} wasn't deleted: {}", failed.id, failed.reason));
            }
        },
    )?;
    unread?;
    if emptied.failed.is_empty() {
        Ok(done)
    } else {
        Err(Error::partial())
    }
}

/// Warns once for each entry whose marks don't read, with the command that deletes it on
/// `server`, and exits 3 when there is any: no `ployz` command deletes or restores one.
fn unreadable(server: &str, kept: &[UnreadableTrash]) -> Result<(), Error> {
    for entry in kept {
        crate::ui::warn(format!(
            "{} on {server} ({}) can't be read, so the Trash keeps it: {}. To delete it, on \
             {server}: sudo zfs destroy -r \"$(zfs list -H -o name | grep '/ployz-trash/{}$')\"",
            entry.id,
            size(entry.used_bytes),
            entry.reason,
            entry.id
        ));
    }
    if kept.is_empty() {
        Ok(())
    } else {
        Err(Error::partial())
    }
}

fn row(entry: &TrashEntry) -> String {
    let restoring = if entry.restoring { "  restoring" } else { "" };
    format!(
        "  {}  {}  {}{restoring}",
        entry.id,
        entry.name,
        size(entry.used_bytes)
    )
}

/// Ask before emptying every entry; `--json` and a script get `retry`, which names each one.
fn confirm_all(server: &str, retry: Rerun, shown: &[String]) -> Result<(), Error> {
    let question = format!(
        "Delete {} in {server}'s Trash for good?",
        entries(shown.len())
    );
    crate::ui::confirm(
        &[shown, &[question]].concat().join("\n"),
        |why| {
            Error::coded(
                RpcErrorCode::ConfirmationRequired,
                format!("Emptying the Trash needs your yes, and {why}. Nothing deleted."),
            )
            .hint(retry)
        },
        "Nothing deleted.",
    )
}

pub(crate) use crate::volume::trash::proven;

async fn connect(root: &ArgMatches) -> Result<Server, Error> {
    let matches = leaf_matches(root);
    if let Some(name) = matches.get_one::<String>("server") {
        return through_cloud(root, name).await;
    }
    let selected = crate::connect::resolve_connections(
        &config_path(matches)?,
        crate::cli::connection(matches),
        matches.get_one::<String>("context").map(String::as_str),
        &MachineLayout::production().socket(),
    )?;
    if selected.connections.len() > 1 {
        return Err(Error::usage(format!(
            "This context reaches {} Servers, and each has its own Trash. Pick one.",
            selected.connections.len()
        ))
        .hint(
            Rerun::again(root)
                .placeholder("connect", "CONNECT")
                .sudo_as_invoked(),
        ));
    }
    let client =
        crate::connect::connect_selected_with(selected, crate::cli::connector(matches)).await?;
    let id = client.entry_id().await?;
    let view = client.runtime_rows().await?;
    let name = view
        .machines()
        .find(|row| row.machine.id == id)
        .map_or_else(|| id.to_string(), |row| row.machine.name.to_string());
    Ok(Server {
        reach: Reach::Socket(client),
        id,
        name,
    })
}

async fn through_cloud(root: &ArgMatches, name: &str) -> Result<Server, Error> {
    let config = config_path(leaf_matches(root))?;
    let credential = cloud::account::from_env(&CredentialStore::beside(&config)).await?;
    let ran = crate::published::run_on(
        &credential,
        "server_trash_ls",
        json!({ "server": name }),
        cloud::http::Carried::default(),
    )
    .await?;
    let listed: Listed = serde_json::from_value(ran.output).map_err(|_| unread())?;
    Ok(Server {
        reach: Reach::Cloud(Box::new(Cloud {
            credential,
            config,
            cluster: listed.cluster,
            trash: listed.trash,
        })),
        id: listed.machine,
        name: listed.server,
    })
}

fn unread() -> Error {
    Error::coded(
        RpcErrorCode::Internal,
        "Ployz Cloud's answer didn't read. Update ployz and try again.",
    )
}

impl Cloud {
    fn signing(&self, nothing: &str) -> Result<DeviceSigning, Error> {
        if !matches!(self.credential, Credential::Device(_)) {
            return Err(Error::coded(
                RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
                format!(
                    "Only a person does this, signed in as themselves. Unset PLOYZ_KEY, or \
                     run it from your own terminal. {nothing}"
                ),
            ));
        }
        DeviceSigning::load(&crate::device::key::path(&self.config))?.ok_or_else(|| {
            Error::coded(
                RpcErrorCode::Unauthenticated,
                format!(
                    "This computer has no device key to approve with. Run ployz login and \
                     approve this computer with your passkey. {nothing}"
                ),
            )
        })
    }
}

fn approve(
    cloud: &Cloud,
    server: &Server,
    action: TrashAction,
    ids: Vec<TrashId>,
    nothing: &str,
) -> Result<String, Error> {
    let cluster = cloud.cluster.ok_or_else(|| {
        Error::unavailable(format!(
            "Couldn't read your cluster's key. Try again. {nothing}"
        ))
    })?;
    let signing = cloud.signing(nothing)?;
    let approval = TrashApproval::drafted(&TrashTerms {
        cluster,
        machine: server.id,
        action,
        ids,
        issued_at: Timestamp::now(),
        signer: SignerKey::Device(signing.device_key()),
    });
    serde_json::to_string(&signing.sign(&approval)?).map_err(Error::command)
}

async fn empty_through(
    cloud: &Cloud,
    server: &Server,
    ids: Vec<TrashId>,
) -> Result<TrashEmptied, Error> {
    let approval = approve(cloud, server, TrashAction::Empty, ids, "Nothing deleted.")?;
    let key = uuid::Uuid::new_v4().to_string();
    let ran = crate::published::run_on(
        &cloud.credential,
        "server_trash_empty",
        json!({ "machine": server.id, "approval": approval }),
        cloud::http::Carried::key(&key),
    )
    .await?;
    serde_json::from_value(ran.output).map_err(|_| unread())
}

async fn read(server: &Server) -> Result<TrashList, Error> {
    let client = match &server.reach {
        Reach::Socket(client) => client,
        Reach::Cloud(cloud) => return Ok(cloud.trash.clone()),
    };
    client
        .call_shared::<op::ListTrash>(ListTrashRequest {}, once())
        .await
        .map_err(|error| {
            let error = Error::from(crate::connect::rpc_error(error));
            if error.report().code == RpcErrorCode::Unsupported {
                error.context(format!(
                    "{} runs a Ployz with no Trash, so it deletes Volume data at once. Upgrade \
                     it to keep deleted data for 7 days.",
                    server.name
                ))
            } else {
                error
            }
        })
}

fn once() -> crate::cluster::Once<'static> {
    Call::once().within(Deadline::Target(TARGET_RPC_TIMEOUT))
}

fn copy(entry: &TrashEntry) -> &'static str {
    match (entry.place, entry.restoring) {
        (TrashPlace::Root, false) => "volume",
        (TrashPlace::Root, true) => "volume (restoring)",
        (TrashPlace::Slot, _) => "mirror or old copy",
        (TrashPlace::Copy, _) => "mirror's old data",
    }
}

pub(crate) fn date(unix_seconds: i64) -> String {
    DateTime::from_timestamp(unix_seconds, 0).map_or_else(
        || unix_seconds.to_string(),
        |at| at.format("%Y-%m-%d %H:%M UTC").to_string(),
    )
}

fn entries(count: usize) -> String {
    if count == 1 {
        "1 entry".to_owned()
    } else {
        format!("{count} entries")
    }
}

#[cfg(test)]
#[path = "trash_tests.rs"]
mod tests;
