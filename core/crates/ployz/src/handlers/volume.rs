//! Authored Volumes in the Config Store: add, list, inspect and remove. Every change
//! is staged in Working State until a Deploy ships it. Mount one into a Service with
//! `volume add --mount` or `set SERVICE.mounts.VOLUME=/PATH`; `unset` detaches it and
//! keeps its data. Only a Deploy of a removed, deployed Volume deletes data, and it
//! asks a person first.

use clap::{ArgAction, ArgMatches, Command};
use ployz_core::cloud_contract::MIN_MANAGED_VOLUME_BYTES;
use ployz_core::config::VolumeKind;
use ployz_core::{
    DockerVolumeName, MachineObservation, MachineStorageObservation, MachineTarget,
    ProvisionedVolumeMaximumBytes, ServiceName, SetVolumeSizeReply, SetVolumeSizeRequest, op,
};
use ployz_store::{
    CreateVolume, Mount, RemoveVolume, SetVolumeSharedWrites, SetVolumeStorage, SystemEvent,
    Trusted, VolumeId, VolumeListing, VolumeName, VolumeQuery, VolumeResized, VolumeStaged,
    VolumeView, VolumesQuery,
};

use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;

use super::shared::staged::{StagedReport, Then};
use super::store;
use super::{Error, leaf_matches};
use crate::cli::{base, positional, switch, value};
use crate::ui::{Cell, Fields, Table, Tone};

pub(super) mod backup;
pub(crate) mod mirror;
pub(crate) mod restore;
pub(super) mod snapshot;
pub(crate) mod trash;

pub(super) fn group(command: Command) -> Command {
    base(command, "Manage Volumes")
}

pub(super) fn add_command(command: Command) -> Command {
    storage_flags(store::scoped(
        command.about("Add a Managed volume (or --docker); staged until you deploy"),
    ))
    .arg(positional("name", true).help("Volume name, unique in the Environment"))
    .arg(
        value("mount", None)
            .action(ArgAction::Append)
            .value_name("SERVICE:/PATH")
            .help("Mount it into a Service at an absolute path; repeatable"),
    )
    .arg(shared_writes_flag())
}

pub(super) fn set_command(command: Command) -> Command {
    storage_flags(store::scoped(command.about(
        "Change a Volume's storage before its first deployment, resize a deployed one, or whether it allows shared writes",
    )))
    .arg(positional("volume", true).help("Volume name"))
    .arg(shared_writes_flag())
    .group(
        clap::ArgGroup::new("volume-change")
            .args(["size", "docker", "shared-writes"])
            .required(true),
    )
}

pub(super) fn inspect_command(command: Command) -> Command {
    store::scoped(command.about("Show a Volume, where it is mounted and where its data lives"))
        .arg(positional("volume", true).help("Volume name"))
}

pub(super) fn list_command(command: Command) -> Command {
    store::scoped(command.about("List Volumes and what the next Deploy does to them"))
}

pub(super) fn rename_command(command: Command) -> Command {
    store::scoped(command.about("Rename a Volume: staged; its data and mounts stay"))
        .arg(positional("volume", true).help("Volume name"))
        .arg(positional("name", true).help("Its new name"))
}

pub(super) fn remove_command(command: Command) -> Command {
    store::scoped(
        command.about("Remove a Volume and detach it; a Deploy of the removal deletes its data"),
    )
    .arg(positional("volume", true).help("Volume name"))
}

pub(super) fn add(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let name = volume_name(matches, "name")?;
    let mounts = matches
        .get_many::<String>("mount")
        .into_iter()
        .flatten()
        .map(|mount| {
            let (service, path) = mount
                .split_once(':')
                .and_then(|(service, path)| Some((ServiceName::parse(service).ok()?, path)))
                .ok_or_else(|| {
                    Error::usage("Expected --mount SERVICE:/PATH, like web:/var/lib/data")
                })?;
            Ok(Mount {
                service,
                path: path.to_owned(),
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let storage = requested_storage(matches);
    let created = store::store(root)?.write(&CreateVolume {
        id: VolumeId::parse(store::mint())?,
        environment: store::environment(matches)?,
        name,
        storage,
        mounts,
        shared_writes: matches.get_one("shared-writes") == Some(&true),
        storage_locked: false,
        restored_from: None,
    })?;
    warn_docker(storage);
    if matches!(storage, VolumeKind::Provisioned { .. }) && no_managed_host(matches) {
        crate::ui::warn(NO_MANAGED_HOST);
    }
    staged(matches, out, &created, "Staged new Volume", "", true)
}

const NO_MANAGED_HOST: &str = "No Server here can host Managed volumes yet, so a Deploy of this one fails until one can: add a Server with Managed volumes, or use --docker instead.";

/// Why `--docker` is not recommended; said when a command asks for one.
const DOCKER_VOLUME: &str = "Docker volume (not recommended): no size limit, and it stays out of backups and Server moves as they arrive.";

/// Best effort, bounded: whether every Server this reaches reports it can't host
/// managed Volumes. Unreachable or unknown answers `false`; the Deploy still checks.
fn no_managed_host(matches: &ArgMatches) -> bool {
    let Ok(runtime) = super::runtime() else {
        return false;
    };
    let context = matches.try_get_one::<String>("context").ok().flatten();
    runtime.block_on(async {
        let observe = async {
            let mut client = super::route::connect(matches, context.map(String::as_str))
                .await
                .ok()?;
            let mut machines = client.machines().await.ok()?;
            crate::cluster::published_machine_storage(&mut machines);
            Some(none_hosts_managed(&machines))
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), observe)
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    })
}

/// `--shared-writes[=true|false]`: let more than one container write the Volume.
fn shared_writes_flag() -> clap::Arg {
    value("shared-writes", None)
        .num_args(0..=1)
        .require_equals(true)
        .default_missing_value("true")
        .value_parser(clap::value_parser!(bool))
        .help("Let more than one container write it: replicas of one Service, or several Services. =false refuses a second writer")
}

fn storage_flags(command: Command) -> Command {
    command
        .arg(
            value("size", None)
                .value_name("GB")
                .value_parser(|size: &str| {
                    let size = ProvisionedVolumeMaximumBytes::parse_gb(size)
                        .map_err(|_| "Use a positive size in GB, such as 5GB or 0.5GB")?;
                    if size.get() < MIN_MANAGED_VOLUME_BYTES {
                        return Err("Use a size of at least 0.1GB, such as 5GB or 0.5GB");
                    }
                    Ok(size)
                })
                .help("Managed volume size limit in GB, such as 10GB; new Volumes default to 5GB"),
        )
        .arg(
            switch("docker", None)
                .conflicts_with("size")
                .help("Use a plain Docker volume, with no size limit (not recommended)"),
        )
}

fn requested_storage(matches: &ArgMatches) -> VolumeKind {
    if matches.get_flag("docker") {
        VolumeKind::Docker {}
    } else if let Some(maximum_bytes) = matches.get_one::<ProvisionedVolumeMaximumBytes>("size") {
        VolumeKind::Provisioned {
            maximum_bytes: *maximum_bytes,
        }
    } else {
        VolumeKind::provisioned_default()
    }
}

pub(super) fn set(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = volume_name(matches, "volume")?;
    if let Some(shared_writes) = matches.get_one::<bool>("shared-writes") {
        let changed = store::store(root)?.write(&SetVolumeSharedWrites {
            environment: store::environment(matches)?,
            volume,
            shared_writes: *shared_writes,
        })?;
        return out
            .reply(&changed, || {
                crate::ui::stream(format_args!(
                    "Shared writes {} for Volume {} in {}/{}; this applies now.",
                    shared_writes_word(changed.volume.shared_writes),
                    changed.volume.name,
                    changed.environment.project,
                    changed.environment.name,
                ));
            })
            .map_err(Into::into);
    }
    set_storage(
        root,
        out,
        &store::store(root)?,
        volume,
        requested_storage(matches),
    )
}

/// What `volume set --size/--docker` does with the Volume, read off the Store's own listing.
#[derive(Debug, PartialEq)]
enum StorageChange {
    /// A staged `SetVolumeStorage`: before the first Deploy, or a change of kind, which the
    /// Store refuses on a deployed Volume with its own message.
    Stage(VolumeKind),
    /// A deployed Managed Volume asked for a Managed size: the Server that writes it takes
    /// the size, from the one the Store records. A smaller size shrinks it, and the Server
    /// refuses one below its floor. The size it already has asks the Server to hold it again,
    /// so a copy an interrupted shrink left larger comes back to it.
    Resize {
        from: ProvisionedVolumeMaximumBytes,
        to: ProvisionedVolumeMaximumBytes,
    },
}

fn storage_change(listing: &VolumeListing, asked: VolumeKind) -> StorageChange {
    match (
        listing.storage_locked,
        listing.volume.storage,
        asked,
        listing.recorded_storage,
    ) {
        (
            true,
            VolumeKind::Provisioned {
                maximum_bytes: current,
            },
            VolumeKind::Provisioned { maximum_bytes },
            Some(recorded),
        ) if maximum_bytes != recorded || current == recorded => StorageChange::Resize {
            from: recorded,
            to: maximum_bytes,
        },
        _ => StorageChange::Stage(asked),
    }
}

fn set_storage(
    root: &ArgMatches,
    out: crate::ui::Answer,
    store: &store::Store<'_>,
    volume: VolumeName,
    asked: VolumeKind,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let environment = store::environment(matches)?;
    let view = store.read(&VolumeQuery {
        environment: environment.clone(),
        volume: volume.clone(),
    })?;
    let storage = match storage_change(&view.volume, asked) {
        StorageChange::Stage(storage) => storage,
        StorageChange::Resize { from, to } => return resize(root, out, store, &view, from, to),
    };
    let changed = store.write(&SetVolumeStorage {
        environment,
        volume,
        storage,
    })?;
    warn_docker(storage);
    staged(
        matches,
        out,
        &changed,
        "Staged Volume storage",
        "already has that storage",
        true,
    )
}

/// `volume set NAME --size N` on a deployed Volume. With Ployz Cloud, Cloud sends
/// `SetVolumeSize` to the Server that writes it and records the size. Without it, this CLI
/// does both. A shrink records before the Server shrinks, so a Deploy never claims more
/// than the copy holds, and puts the old size back if the Server refuses.
fn resize(
    root: &ArgMatches,
    out: crate::ui::Answer,
    store: &store::Store<'_>,
    view: &VolumeView,
    from: ProvisionedVolumeMaximumBytes,
    to: ProvisionedVolumeMaximumBytes,
) -> Result<crate::ui::Done, Error> {
    let volume = &view.volume.volume;
    let resized = match store.backend() {
        store::Backend::Cloud(runtime, credential) => {
            let body = serde_json::json!({
                "environment": { "project": view.environment.project, "environment": view.environment.name },
                "maximum_bytes": to,
            });
            let path = format!("volumes/{}/resize", volume.id);
            runtime
                .block_on(crate::cloud::account::refusable_operation::<
                    SetVolumeSizeReply,
                >(
                    credential, reqwest::Method::POST, &path, Some(&body)
                ))
                .map_err(|error| store.fail(error))?
        }
        store::Backend::Local(config, who) => {
            let record = |from, to| {
                let event = SystemEvent::VolumeResized(VolumeResized {
                    environment: view.environment.id.clone(),
                    volume: volume.id.clone(),
                    from,
                    to,
                    unheld: None,
                });
                config.system(&who.organization, &event, &Trusted::default())
            };
            let shrink = to < from;
            if shrink {
                record(from, to)?;
            }
            let held = set_size(root, store, view, to, to <= from);
            if held.is_err() && shrink {
                record(to, from)?;
            }
            let held = held?;
            if !shrink {
                record(from, to)?;
            }
            held
        }
    };
    out.reply(&resized, || {
        crate::ui::stream(format_args!(
            "Volume {} now holds {}.",
            volume.name, resized.bound_bytes
        ));
    })
    .map_err(Into::into)
}

/// One `SetVolumeSize` to the Server that writes the Volume `view` names.
fn set_size(
    root: &ArgMatches,
    store: &store::Store<'_>,
    view: &VolumeView,
    maximum_bytes: ProvisionedVolumeMaximumBytes,
    allow_shrink: bool,
) -> Result<SetVolumeSizeReply, Error> {
    let volume = &view.volume.volume;
    let (_, docker) = restore::docker_volume(store, &volume.name, &volume.id, &view.environment)?;
    let matches = leaf_matches(root);
    super::runtime()?.block_on(async {
        let writer = snapshot::writer(matches, &volume.name, &docker).await?;
        writer
            .client
            .call_shared::<op::SetVolumeSize>(
                SetVolumeSizeRequest {
                    name: docker,
                    maximum_bytes,
                    allow_shrink,
                },
                Call::once()
                    .to(&MachineTarget::from(&writer.id))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(|error| crate::connect::rpc_error(error).into())
    })
}

/// Said once the store took a Docker volume, so a refused change stays quiet.
fn warn_docker(storage: VolumeKind) {
    if matches!(storage, VolumeKind::Docker {}) {
        crate::ui::warn(DOCKER_VOLUME);
    }
}

fn shared_writes_word(shared_writes: bool) -> &'static str {
    if shared_writes { "on" } else { "off" }
}

fn storage_word(storage: VolumeKind) -> String {
    match storage {
        VolumeKind::Docker {} => "Docker volume (no size limit)".into(),
        VolumeKind::Provisioned { maximum_bytes } => {
            format!("Managed volume ({maximum_bytes} limit)")
        }
    }
}

fn deployed_managed<'a>(
    store: &store::Store<'_>,
    environment: &ployz_store::EnvironmentSummary,
    listings: impl IntoIterator<Item = (usize, &'a VolumeListing)>,
) -> (Vec<usize>, Vec<(VolumeName, DockerVolumeName)>) {
    listings
        .into_iter()
        .filter(|(_, listing)| {
            listing.deployed && matches!(listing.volume.storage, VolumeKind::Provisioned { .. })
        })
        .filter_map(|(at, listing)| {
            let (_, docker) = restore::docker_volume(
                store,
                &listing.volume.name,
                &listing.volume.id,
                environment,
            )
            .ok()?;
            Some((at, (listing.volume.name.clone(), docker)))
        })
        .unzip()
}

fn runtime_places(
    root: &ArgMatches,
    store: &store::Store<'_>,
    environment: &ployz_store::EnvironmentSummary,
    listings: &[VolumeListing],
) -> Vec<Option<mirror::Places>> {
    let (at, wanted) = deployed_managed(store, environment, listings.iter().enumerate());
    let mut found: Vec<Option<mirror::Places>> = listings.iter().map(|_| None).collect();
    match mirror::placed(root, &wanted) {
        Ok(places) => {
            for (at, places) in at.into_iter().zip(places) {
                if let Some(slot) = found.get_mut(at) {
                    *slot = Some(places);
                }
            }
        }
        Err(why) => crate::ui::note(format_args!(
            "Couldn't ask the Servers where each Volume's data lives: {why}"
        )),
    }
    found
}

pub(super) fn list(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store::store(root)?;
    let view = store.read(&VolumesQuery {
        environment: store::environment(matches)?,
    })?;
    let places = runtime_places(root, &store, &view.environment, &view.volumes);
    let mut table = Table::new(
        [
            "VOLUME",
            "STORAGE",
            "SHARED WRITES",
            "MOUNTS",
            "DEPLOYED",
            "NEXT DEPLOY",
            "SERVER",
            "USED",
            "MIRRORS",
        ],
        format!("No Volumes in {} yet.", view.environment.name),
    );
    for (listing, places) in view.volumes.iter().zip(&places) {
        let mounts: Vec<String> = listing
            .mounts
            .iter()
            .map(|mount| format!("{}:{}", mount.service, mount.path))
            .collect();
        table.row([
            Cell::from(listing.volume.name.to_string()),
            Cell::from(storage_word(listing.volume.storage)),
            Cell::from(shared_writes_word(listing.volume.shared_writes)),
            Cell::from(mounts.join(",")),
            if listing.deployed {
                Cell::status("yes", Tone::Good)
            } else {
                Cell::from("no")
            },
            listing.change.as_ref().map_or_else(
                || Cell::from(""),
                |change| Cell::status(super::store::word(change), Tone::Change),
            ),
            Cell::from(
                places
                    .as_ref()
                    .and_then(|places| places.server.clone())
                    .unwrap_or_default(),
            ),
            match places.as_ref().and_then(|places| places.warning.clone()) {
                Some(warning) => Cell::status(warning, Tone::Bad),
                None => Cell::from(
                    places
                        .as_ref()
                        .and_then(mirror::Places::used)
                        .unwrap_or_default(),
                ),
            },
            match places {
                Some(places) => {
                    let (text, tone) = places.protection();
                    Cell::status(text, tone)
                }
                None => Cell::from(""),
            },
        ]);
    }
    let mut value = serde_json::to_value(&view).map_err(Error::command)?;
    if let Some(volumes) = value
        .get_mut("volumes")
        .and_then(serde_json::Value::as_array_mut)
    {
        for (entry, places) in volumes.iter_mut().zip(&places) {
            if let (Some(entry), Some(places)) = (entry.as_object_mut(), places) {
                entry.insert(
                    "places".to_owned(),
                    serde_json::to_value(places).map_err(Error::command)?,
                );
            }
        }
    }
    out.list(&value, &table).map_err(Into::into)
}

pub(super) fn inspect(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = volume_name(matches, "volume")?;
    let store = store::store(root)?;
    let view = store.read(&VolumeQuery {
        environment: store::environment(matches)?,
        volume,
    })?;
    let listing = &view.volume;
    let places = runtime_places(
        root,
        &store,
        &view.environment,
        std::slice::from_ref(listing),
    )
    .into_iter()
    .next()
    .flatten();
    let mut record = Fields::new()
        .field("volume", &listing.volume.name)
        .field("storage", storage_word(listing.volume.storage))
        .field(
            "storage settings",
            if listing.storage_locked {
                match listing.volume.storage {
                    VolumeKind::Provisioned { .. } => {
                        "deployed; ployz volume set --size resizes it (Ployz Cloud)"
                    }
                    VolumeKind::Docker {} => "locked after deployment was requested",
                }
            } else {
                "editable before deployment"
            },
        )
        .field(
            "shared writes",
            shared_writes_word(listing.volume.shared_writes),
        )
        .field("deployed", if listing.deployed { "yes" } else { "no" });
    if let Some(change) = &listing.change {
        record.push("next deploy", super::store::word(change));
    }
    for mount in &listing.mounts {
        record.push(
            "mounted by",
            format_args!("{} at {}", mount.service, mount.path),
        );
    }
    let mut value = serde_json::to_value(&view).map_err(Error::command)?;
    if let Some(places) = &places {
        record.push(
            "server",
            places
                .server
                .as_deref()
                .unwrap_or("no Server says it writes it"),
        );
        record.push(
            "in use",
            match &places.in_use {
                Some(container) => format!("yes, by {container}"),
                None => "no; nothing runs on it".to_owned(),
            },
        );
        if let Some(used) = places.used() {
            record.push("used", used);
        }
        if let Some(warning) = &places.warning {
            record.push("warning", warning);
        }
        record.push("protection", places.protection().0);
        for mirror in &places.mirrors {
            let size = mirror.size_bytes.map_or_else(String::new, |bytes| {
                format!(" · {}", super::shared::disk::size(bytes))
            });
            record.push(
                "mirror",
                format_args!(
                    "{} on {}: {}{size}",
                    mirror.mirror,
                    mirror.server,
                    mirror.shown()
                ),
            );
        }
        for kept in &places.not_in_use {
            record.push(
                "not in use",
                format_args!("on {}: {}", kept.server, kept.why),
            );
        }
        for silent in &places.silent {
            record.push("unknown", format_args!("{}: {}", silent.server, silent.why));
        }
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "places".to_owned(),
                serde_json::to_value(places).map_err(Error::command)?,
            );
        }
    }
    let next = places
        .as_ref()
        .map(|places| mirror::pull_now(places, root, &listing.volume.name))
        .unwrap_or_default();
    out.reply(&value, || {
        crate::ui::record(&record);
        for next in &next {
            crate::ui::hint(next);
        }
    })
    .map_err(Into::into)
}

pub(super) fn rename(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = volume_name(matches, "volume")?;
    let name = volume_name(matches, "name")?;
    let renamed = store::store(root)?.write(&ployz_store::RenameVolume {
        environment: store::environment(matches)?,
        volume,
        name,
    })?;
    staged(
        matches,
        out,
        &renamed,
        "Staged rename of Volume",
        "already has that name",
        false,
    )
}

pub(super) fn remove(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let volume = volume_name(matches, "volume")?;
    let removed = store::store(root)?.write(&RemoveVolume {
        environment: store::environment(matches)?,
        volume,
    })?;
    staged(
        matches,
        out,
        &removed,
        "Staged removal of Volume",
        "",
        false,
    )
}

/// Servers were seen and each says it is Docker only; one not
/// answering might host them.
fn none_hosts_managed(machines: &[MachineObservation]) -> bool {
    !machines.is_empty()
        && machines
            .iter()
            .all(|machine| machine.storage == Some(MachineStorageObservation::Stateless))
}

/// A staged Volume change and `ployz deploy` to ship it. A change that was already
/// so says nothing changed: `already` follows the Volume, as in `Volume data already
/// has that name`. `storage`: say the Volume's storage too, when the change set it.
fn staged(
    matches: &ArgMatches,
    out: crate::ui::Answer,
    result: &VolumeStaged,
    what: &str,
    already: &str,
    storage: bool,
) -> Result<crate::ui::Done, Error> {
    let (followed, done) = StagedReport::of(
        matches,
        result,
        format!("{what} {}", result.volume.name),
        format!("Volume {} {already}", result.volume.name),
        Then::Deploy,
    )
    .reply_changes(out, || {
        if storage {
            crate::ui::stream(format_args!(
                "Storage: {}",
                storage_word(result.volume.storage)
            ));
        }
    })?;
    followed.say();
    Ok(done)
}

use super::store::volume_name;

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::{Machine, MembershipObservation, WireGuardPublicKey};

    fn server(seed: u8, storage: Option<MachineStorageObservation>) -> MachineObservation {
        let mut observed = MachineObservation::new(
            Machine {
                labels: Default::default(),
                accepts_builds: true,
                accepts_services: true,
                accepts_ingress: true,
                id: char::from(b'a' + seed)
                    .to_string()
                    .repeat(32)
                    .parse()
                    .unwrap(),
                name: format!("node-{seed}").parse().unwrap(),
                subnet: format!("10.210.{seed}.0/24").parse().unwrap(),
                public_key: WireGuardPublicKey([seed; 32]),
                waypost_key: ployz_core::WaypostPublicKey([8; 32]),
                public_ip: None,
                advertised_endpoints: Vec::new(),
                runtime: Default::default(),
                join_approval: None,
                build_concurrency: None,
            },
            MembershipObservation::Up,
        );
        observed.storage = storage;
        observed
    }

    #[test]
    fn only_a_deployed_managed_volume_asked_for_a_size_resizes() {
        let gb = |size| ProvisionedVolumeMaximumBytes::parse_gb(size).unwrap();
        let listing = |storage_locked, storage, recorded_storage| VolumeListing {
            volume: ployz_store::VolumeSummary {
                id: VolumeId::parse(store::mint()).unwrap(),
                name: VolumeName::parse("data").unwrap(),
                storage,
                shared_writes: false,
            },
            mounts: Vec::new(),
            deployed: storage_locked,
            storage_locked,
            born: false,
            origin: None,
            recorded_storage,
            change: None,
            restore: None,
        };
        let managed = VolumeKind::Provisioned {
            maximum_bytes: gb("10"),
        };
        let twenty = VolumeKind::Provisioned {
            maximum_bytes: gb("20"),
        };
        let docker = VolumeKind::Docker {};
        let thirty = VolumeKind::Provisioned {
            maximum_bytes: gb("30"),
        };
        for (locked, storage, recorded, asked, change) in [
            (false, managed, None, twenty, StorageChange::Stage(twenty)),
            (
                true,
                managed,
                Some(gb("10")),
                twenty,
                StorageChange::Resize {
                    from: gb("10"),
                    to: gb("20"),
                },
            ),
            (
                true,
                managed,
                Some(gb("10")),
                managed,
                StorageChange::Resize {
                    from: gb("10"),
                    to: gb("10"),
                },
            ),
            (
                true,
                managed,
                Some(gb("20")),
                managed,
                StorageChange::Resize {
                    from: gb("20"),
                    to: gb("10"),
                },
            ),
            (
                true,
                managed,
                Some(gb("10")),
                docker,
                StorageChange::Stage(docker),
            ),
            (
                true,
                twenty,
                Some(gb("20")),
                managed,
                StorageChange::Resize {
                    from: gb("20"),
                    to: gb("10"),
                },
            ),
            (true, docker, None, twenty, StorageChange::Stage(twenty)),
            // A restore staged the older size: the size the Servers hold stages back,
            // another size resizes.
            (
                true,
                managed,
                Some(gb("20")),
                twenty,
                StorageChange::Stage(twenty),
            ),
            (
                true,
                managed,
                Some(gb("20")),
                thirty,
                StorageChange::Resize {
                    from: gb("20"),
                    to: gb("30"),
                },
            ),
        ] {
            assert_eq!(
                storage_change(&listing(locked, storage, recorded), asked),
                change,
                "locked {locked}, {storage:?} recorded {recorded:?} asked {asked:?}"
            );
        }
    }

    #[test]
    fn only_servers_that_all_say_docker_only_warn() {
        let stateless = Some(MachineStorageObservation::Stateless);
        assert!(none_hosts_managed(&[
            server(0, stateless),
            server(1, stateless)
        ]));
        assert!(!none_hosts_managed(&[]));
        assert!(!none_hosts_managed(&[
            server(0, stateless),
            server(1, None)
        ]));
        assert!(!none_hosts_managed(&[
            server(0, stateless),
            server(1, Some(MachineStorageObservation::Ready)),
        ]));
    }
}
