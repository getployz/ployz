//! Volumes. `volume add` makes a Managed Volume's first copy on one Server, never a
//! Deploy, since a first copy needs every Server that could hold one to answer first.

use clap::{ArgMatches, Command};
use ployz_core::cloud_contract::MIN_MANAGED_VOLUME_BYTES;
use ployz_core::patch::Patch;
use ployz_core::{
    DockerVolumeName, Hint, ProvisionedVolumeMaximumBytes, RawVolumeSource, RequestedServiceSpec,
    ServiceName, VolumeBirth,
};
use serde_json::json;

use super::authoring::Authoring;
use super::{Error, leaf_matches, place, runtime};
use crate::cli::Rerun;
use crate::cli::{base, positional, value};
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;
use crate::ui::{Answer, Done};
use crate::ui::{Cell, Fields, Table, Tone};
use crate::volume::mirror::places as mirror_places;
use located::{Environment, Located, Reach};
use ployz_client::deploy::VolumeSnapshot;
use ployz_core::{
    MachineTarget, ObservedVolume, RpcError, RpcErrorCode, SetVolumeSizeRefused,
    SetVolumeSizeRequest, SizeRefusal, VolumeCopy, VolumeName, op,
};

pub(super) mod backup;
mod located;
pub(crate) mod mirror;
pub(super) mod snapshot;
pub(crate) mod trash;

pub(super) fn group(command: Command) -> Command {
    base(command, "Manage Volumes")
}

pub(super) fn add_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Make a staged Service's new Volume on one Server, and start what mounts it there",
    ))
    .long_about(
        "Make a new Managed Volume that a staged Service mounts, as ployz service add \
         SERVICE --volume NAME:/PATH staged it, on the Server you name, and start what \
         mounts it there. Run it again to finish one that stopped.",
    )
    .arg(positional("name", true).help("Volume name, as the staged Service mounts it"))
    .arg(
        value("server", None)
            .value_name("SERVER")
            .help("The Server that holds it [default: the only Server]"),
    )
    .arg(size_flag().help("Size limit in GB, such as 10GB [default: what the Service declares]"))
    .arg(super::unavailable::unbuilt_value("mount", "SERVICE:/PATH"))
}

/// Make the first copy of a Volume a staged draft mounts, under a Deploy lease on every
/// Server, and stage the birth it made it with.
pub(super) fn add(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    super::unavailable::refuse_unbuilt(root, &["mount"])?;
    let matches = leaf_matches(root);
    let typed = matches
        .get_one::<String>("name")
        .cloned()
        .unwrap_or_default();
    let name = DockerVolumeName::parse(&typed)?;
    let size = matches
        .get_one::<ProvisionedVolumeMaximumBytes>("size")
        .copied();
    let server = matches.get_one::<String>("server").cloned();
    let config = super::config_path(matches)?;
    runtime()?.block_on(async {
        let mut authoring = Authoring::open(root).await?;
        let namespace = &authoring.namespace.clone();
        let staged = authoring.staged().await?;
        let declared = declared(&staged, &name);
        let Some((_, declared_size, birth)) = declared.first() else {
            let physical = namespace.volume_name(&name);
            let base = authoring.base();
            let mounted: Vec<String> = (base.services())
                .filter(|(_, _, specs)| {
                    (specs.iter()).any(|spec| {
                        (spec.mount_graph.volume_graph().mounted_volumes())
                            .any(|volume| volume.source.managed_docker_volume_name() == Some(&physical))
                    })
                })
                .map(|(_, service, _)| service.to_string())
                .collect();
            if !mounted.is_empty() {
                return Ok(out.done(
                    &json!({ "namespace": namespace, "volume": name, "made": false, "mounted_by": mounted }),
                    format!("{name} already runs in {namespace}, mounted by {}.", mounted.join(", ")),
                )?);
            }
            return Err(Error::not_found(format!(
                "No Service staged in {namespace} mounts {name}."
            ))
            .hint(Hint::Next(format!(
                "ployz service add SERVICE --image IMAGE --volume {name}:/PATH"
            ))));
        };
        let machines = &authoring.live.machines;
        let target = match (&server, &machines[..]) {
            (Some(server), _) => (machines.iter())
                .find(|machine| machine.machine.name.as_str() == server)
                .ok_or_else(|| {
                    Error::not_found(format!("No Server is named {server}."))
                        .hint(Hint::Inspect("ployz server ls".into()))
                })?,
            (None, [only]) => only,
            (None, _) => {
                return Err(Error::choice_required(
                    "More than one Server could hold the Volume; name one with --server.",
                )
                .hint(Hint::Valid(
                    machines.iter().map(|machine| machine.machine.name.to_string()).collect(),
                )));
            }
        };
        let size = size.unwrap_or(*declared_size);
        let mut birth = birth.clone();
        birth.first_on = Some(target.machine.id);
        let staged = authoring
            .staging
            .update(namespace, |patch| {
                for draft in patch.new_services().to_vec() {
                    if declared_in(&draft, &name).is_some() {
                        patch.put_new(restamped(&draft, &name, size, &birth)?);
                    }
                }
                Ok::<_, Error>(())
            })
            .await?;
        // Only the drafts that mount it start, the first of them making its copy, along with
        // every other new Volume they mount, each on the Server its birth names.
        let mut mounting = Patch::empty(namespace.clone());
        let mut first_copies = ployz_client::patch::FirstCopies::new();
        for draft in staged.new_services() {
            if declared_in(draft, &name).is_none() {
                continue;
            }
            for (volume, born) in births(draft) {
                if let Some(home) = born.first_on {
                    first_copies.insert(namespace.volume_name(volume), home);
                }
            }
            mounting.put_new(draft.clone());
        }
        // The drafts come from staging, maybe Cloud's: a person confirms what this signs.
        let cleared = super::deploy::run::person_confirms(&mounting, &authoring, false)?;
        let signer = super::deploy::run::signer(&config, &cleared)?;
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let cancellation = super::cancellation_on_ctrl_c();
        let deploying = ployz_client::patch::deploy(
            &mut authoring.client,
            &mounting,
            &signer,
            &cancellation,
            Some(sender),
            &first_copies,
        );
        let telling = async {
            let mut told = std::collections::BTreeMap::new();
            while let Some(event) = events.recv().await {
                super::deploy::run::tell(&event, &mut told);
            }
        };
        let (deployed, ()) = tokio::join!(deploying, telling);
        let deployed = deployed?;
        let succeeded = deployed
            .as_ref()
            .is_none_or(super::deploy::run::finished_everywhere);
        if succeeded {
            authoring
                .staging
                .update(namespace, |patch| {
                    ployz_core::patch::drop_shipped(patch, &staged, &mounting);
                    Ok::<_, Error>(())
                })
                .await?;
        }
        let started: Vec<String> = mounting
            .new_services()
            .iter()
            .map(|draft| draft.name.to_string())
            .collect();
        let server = &target.machine.name;
        let answer = json!({
            "namespace": namespace,
            "volume": name,
            "server": server,
            "maximum_bytes": size,
            "started": started,
            "outcome": deployed.as_ref().map(|deployed| &deployed.outcome),
        });
        if !succeeded {
            return Err(out.failed_after(
                answer,
                Error::coded(
                    ployz_core::RpcErrorCode::Internal,
                    "The Volume's first copy didn't finish; run the same command again.",
                )
                .outcome(),
            ));
        }
        Ok(out.done(
            &answer,
            format!(
                "Made {name} on {server} in {namespace}, with {} mounting it.",
                started.join(", ")
            ),
        )?)
    })
}

/// Each draft in `patch` that mounts Managed Volume `name`, with the size and birth it
/// declares.
pub(super) fn declared(
    patch: &Patch,
    name: &DockerVolumeName,
) -> Vec<(ServiceName, ProvisionedVolumeMaximumBytes, VolumeBirth)> {
    (patch.new_services().iter())
        .filter_map(|draft| {
            let (size, birth) = declared_in(draft, name)?;
            Some((draft.name.clone(), size, birth.clone()))
        })
        .collect()
}

fn declared_in<'a>(
    draft: &'a RequestedServiceSpec,
    name: &DockerVolumeName,
) -> Option<(ProvisionedVolumeMaximumBytes, &'a VolumeBirth)> {
    (draft.mount_graph.volume_graph().volumes().iter()).find_map(|volume| {
        match volume.source.kind() {
            RawVolumeSource::Provisioned {
                name: declared,
                maximum_bytes,
                birth: Some(birth),
                ..
            } if declared == name => Some((*maximum_bytes, birth)),
            RawVolumeSource::Provisioned { .. }
            | RawVolumeSource::Bind { .. }
            | RawVolumeSource::External { .. }
            | RawVolumeSource::Ordinary { .. }
            | RawVolumeSource::Tmpfs { .. } => None,
        }
    })
}

/// Every Managed Volume `draft` declares with a birth, by its declared name.
fn births(draft: &RequestedServiceSpec) -> Vec<(&DockerVolumeName, &VolumeBirth)> {
    (draft.mount_graph.volume_graph().volumes().iter())
        .filter_map(|volume| match volume.source.kind() {
            RawVolumeSource::Provisioned {
                name,
                birth: Some(birth),
                ..
            } => Some((name, birth)),
            RawVolumeSource::Provisioned { .. }
            | RawVolumeSource::Bind { .. }
            | RawVolumeSource::External { .. }
            | RawVolumeSource::Ordinary { .. }
            | RawVolumeSource::Tmpfs { .. } => None,
        })
        .collect()
}

/// `draft` with Volume `name` declared at `size` and born as `birth`, and each other new
/// Volume it mounts placed on the same Server.
fn restamped(
    draft: &RequestedServiceSpec,
    name: &DockerVolumeName,
    size: ProvisionedVolumeMaximumBytes,
    birth: &VolumeBirth,
) -> Result<RequestedServiceSpec, Error> {
    let mut spec = serde_json::to_value(draft).expect("a spec is JSON");
    let volumes = spec
        .get_mut("volumes")
        .and_then(serde_json::Value::as_array_mut);
    for volume in volumes.into_iter().flatten() {
        let Some(source) = volume
            .get_mut("source")
            .and_then(serde_json::Value::as_object_mut)
        else {
            continue;
        };
        if source.get("kind") != Some(&json!("provisioned")) {
            continue;
        }
        if source.get("name") == Some(&json!(name)) {
            source.insert("maximum_bytes".into(), json!(size));
            source.insert("birth".into(), json!(birth));
        } else if let Some(unplaced) = (source.get_mut("birth"))
            .and_then(serde_json::Value::as_object_mut)
            .filter(|other| other.get("first_on").is_none_or(serde_json::Value::is_null))
        {
            // Another new Volume of the same Service starts beside it.
            unplaced.insert("first_on".into(), json!(birth.first_on));
        }
    }
    serde_json::from_value(spec).map_err(|error| {
        Error::caused(
            ployz_core::RpcErrorCode::Internal,
            "The staged Service's Volume couldn't be updated.",
            error,
        )
    })
}

pub(super) fn set_command(command: Command) -> Command {
    place::scoped(command.about("Resize a Volume on the Server that writes it, while it runs"))
        .override_usage("ployz volume set [OPTIONS] --size <GB> <volume>")
        .arg(positional("volume", true).help("Volume name"))
        .arg(size_flag().help("New size limit in GB, such as 20GB"))
        .arg(super::unavailable::unbuilt_switch("docker"))
        .arg(
            super::unavailable::unbuilt_value("shared-writes", "BOOL")
                .num_args(0..=1)
                .require_equals(true)
                .default_missing_value("true")
                .value_parser(clap::value_parser!(bool)),
        )
        .group(
            clap::ArgGroup::new("volume-change")
                .args(["size", "docker", "shared-writes"])
                .required(true),
        )
}

pub(super) fn inspect_command(command: Command) -> Command {
    place::scoped(command.about("Show a Volume, where it is mounted and where its data lives"))
        .arg(positional("volume", true).help("Volume name"))
}

pub(super) fn list_command(command: Command) -> Command {
    place::scoped(command.about("List Volumes and what the next Deploy does to them"))
}

pub(super) fn rename_command(command: Command) -> Command {
    place::scoped(command.about("Rename a Volume: staged; its data and mounts stay"))
        .arg(positional("volume", true).help("Volume name"))
        .arg(positional("name", true).help("Its new name"))
}

pub(super) fn remove_command(command: Command) -> Command {
    place::scoped(command.about(
        "Delete a Volume no running Service mounts; its data waits in its Server's Trash for 7 days",
    ))
    .arg(positional("volume", true).help("Volume name"))
    .arg(crate::cli::yes("Delete without asking"))
}

fn size_flag() -> clap::Arg {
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
}

/// Resize a Volume on the Server that writes it. A shrink stops above what its data uses,
/// which the Server checks, and at the size its running Services' specs declare, since a
/// Deploy of one of them refuses a smaller copy.
pub(super) fn set(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    super::unavailable::refuse_unbuilt(root, &["docker", "shared-writes"])?;
    let matches = leaf_matches(root);
    let name = located::named(matches, "volume")?;
    let wanted = *matches
        .get_one::<ProvisionedVolumeMaximumBytes>("size")
        .ok_or_else(|| Error::usage("Name the new size limit with --size, such as --size 20GB."))?;
    let (server, resized) = runtime()?.block_on(async {
        let environment = Environment::open(root, Reach::Change).await?;
        let volume = environment.volume(&name);
        size_refusal(&volume, wanted)?;
        let (writer, server) = environment.writer(&volume).await?;
        let resized = environment
            .client
            .call_shared::<op::SetVolumeSize>(
                SetVolumeSizeRequest {
                    name: volume.docker.clone(),
                    maximum_bytes: wanted,
                    allow_shrink: true,
                    deploy_lease: None,
                },
                Call::once()
                    .to(&MachineTarget::from(&writer))
                    .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
            )
            .await
            .map_err(|error| size_refused(&name, &server, crate::connect::rpc_error(error)))?;
        Ok::<_, Error>((server, resized))
    })?;
    Ok(out.done(
        &json!({ "volume": name, "server": server, "maximum_bytes": resized.bound_bytes }),
        format!(
            "{name} on {server} now holds up to {}.",
            resized.bound_bytes
        ),
    )?)
}

/// Refuse a size below what a running Service's spec declares for the Volume: that
/// Service's next Deploy would refuse the smaller copy.
fn size_refusal(volume: &Located, wanted: ProvisionedVolumeMaximumBytes) -> Result<(), Error> {
    match volume.declared() {
        Some(declared) if wanted < declared => {
            let name = &volume.name;
            let at_least = gb_flag(declared);
            Err(Error::conflict(format!(
                "{} deploys {name} at {at_least}, so it can't shrink below that. Nothing changed.",
                volume.services(),
            ))
            .hint(Hint::Next(format!(
                "ployz volume set {name} --size {at_least}"
            ))))
        }
        Some(_) | None => Ok(()),
    }
}

/// A Server's refusal of a size, said with the floor it sent.
fn size_refused(name: &VolumeName, server: &str, error: RpcError) -> Error {
    match error.evidence::<SetVolumeSizeRefused>() {
        Some(SetVolumeSizeRefused {
            reason: SizeRefusal::BelowFloor,
            floor_bytes: Some(floor),
            ..
        }) => {
            let at_least = gb_flag(floor);
            Error::conflict(format!(
                "{name} on {server} holds too much data to shrink below {at_least}. Nothing changed."
            ))
            .hint(Hint::Next(format!("ployz volume set {name} --size {at_least}")))
        }
        _ => Error::from(error),
    }
}

/// `size` as `--size` takes it, rounded up to a tenth of a GB: `5GB`, `5.7GB`.
fn gb_flag(size: ProvisionedVolumeMaximumBytes) -> String {
    let tenths = size.get().div_ceil(100_000_000);
    match tenths % 10 {
        0 => format!("{}GB", tenths / 10),
        rest => format!("{}.{rest}GB", tenths / 10),
    }
}

pub(super) fn list(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let (namespace, listed) = runtime()?.block_on(async {
        let environment = Environment::open(root, Reach::Read).await?;
        let volumes = environment.volumes();
        let rows = environment.client.runtime_rows().await?;
        let mut listed = Vec::with_capacity(volumes.len());
        for volume in volumes {
            let places =
                mirror_places(&environment.client, &rows, &volume.name, &volume.docker).await;
            listed.push(Listed { volume, places });
        }
        Ok::<_, Error>((environment.namespace, listed))
    })?;
    let mut table = Table::new(
        ["VOLUME", "MOUNTED BY", "SERVER", "USED", "MIRRORS"],
        format!("No Volumes in {namespace} yet."),
    );
    for Listed { volume, places } in &listed {
        let (protection, tone) = places.protection();
        table.row([
            Cell::from(volume.name.to_string()),
            Cell::from(volume.services()),
            Cell::from(places.server.clone().unwrap_or_default()),
            match &places.warning {
                Some(warning) => Cell::status(warning.clone(), Tone::Bad),
                None => Cell::from(places.used().unwrap_or_default()),
            },
            Cell::status(protection, tone),
        ]);
    }
    Ok(out.list(
        &json!({ "namespace": namespace, "volumes": listed }),
        &table,
    )?)
}

#[derive(serde::Serialize)]
struct Listed {
    #[serde(flatten)]
    volume: Located,
    places: crate::volume::mirror::Places,
}

pub(super) fn inspect(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let name = located::named(leaf_matches(root), "volume")?;
    let (namespace, volume, places) = runtime()?.block_on(async {
        let environment = Environment::open(root, Reach::Read).await?;
        let volume = environment.volume(&name);
        let rows = environment.client.runtime_rows().await?;
        let places = mirror_places(&environment.client, &rows, &name, &volume.docker).await;
        Ok::<_, Error>((environment.namespace, volume, places))
    })?;
    if volume.mounts.is_empty() && places.server.is_none() && places.mirrors.is_empty() {
        return Err(
            Error::not_found(format!("No Volume {name} is in {namespace}."))
                .hint(Hint::Inspect("ployz volume ls".into())),
        );
    }
    let mut record = Fields::new()
        .field("volume", &volume.name)
        .field("on its server", &volume.docker);
    for mount in &volume.mounts {
        record.push(
            "mounted by",
            format_args!("{} (set to {})", mount.service, mount.maximum_bytes),
        );
    }
    record.push("server", places.server.as_deref().unwrap_or("unknown"));
    record.push(
        "in use",
        match &places.in_use {
            Some(container) => format!("yes, by {container}"),
            None => "no".to_owned(),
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
                mirror.mirror, mirror.server, mirror.state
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
    out.reply(
        &json!({ "namespace": namespace, "volume": volume, "places": places }),
        || {
            crate::ui::record(&record);
        },
    )
    .map_err(Into::into)
}

/// Delete a Volume no running Service mounts, every copy a Server holds by the copy it
/// read, after the person's yes. Its data goes to each Server's Trash for 7 days.
pub(super) fn remove(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let matches = leaf_matches(root);
    let name = located::named(matches, "volume")?;
    let removed = runtime()?.block_on(async {
        let environment = Environment::open(root, Reach::Change).await?;
        let volume = environment.volume(&name);
        let (servers, _) =
            crate::volume::mirror::seen_on(environment.client.clone(), &volume.docker).await?;
        let mirrors: Vec<String> = (servers.seen.iter())
            .filter(|seen| matches!(seen.copy, Ok(Some(VolumeCopy::Slot { .. }))))
            .map(|seen| seen.name.clone())
            .collect();
        removal_refusal(&volume, &mirrors)?;
        let observed = VolumeSnapshot::from_partial(environment.held.clone())?;
        let copies: Vec<(ObservedVolume, String)> = (observed.observations().iter())
            .filter(|copy| copy.id.name == volume.docker)
            .map(|copy| {
                let server = (environment.live.machines.iter())
                    .find(|machine| machine.machine.id == copy.id.machine_id)
                    .map_or_else(
                        || copy.id.machine_id.to_string(),
                        |machine| machine.machine.name.to_string(),
                    );
                (observed.observed(copy.id.clone()), server)
            })
            .collect();
        if copies.is_empty() {
            return Err(Error::not_found(format!(
                "No Server holds {name} in {}.",
                environment.namespace
            ))
            .hint(Hint::Inspect("ployz volume ls".into())));
        }
        let on: Vec<&str> = copies.iter().map(|(_, server)| server.as_str()).collect();
        let on = on.join(", ");
        if !matches.get_flag("yes") {
            crate::ui::confirm(
                &format!("Delete {name} on {on}? Its data waits in the Trash for 7 days."),
                |why| {
                    Error::coded(
                        RpcErrorCode::ConfirmationRequired,
                        format!("Deleting a Volume needs your yes, and {why}. Nothing changed."),
                    )
                    .hint(Rerun::again(root).switch("yes"))
                },
                "Nothing changed.",
            )?;
        }
        for (copy, _) in &copies {
            environment
                .client
                .remove_volume_on(copy, false, None)
                .await?;
        }
        // A Server that didn't answer may hold a copy, which stays.
        let silent: Vec<String> = (observed.machine_failures().iter())
            .map(|failure| failure.machine_id)
            .chain(observed.omissions().iter().copied())
            .map(|id| {
                (environment.live.machines.iter())
                    .find(|machine| machine.machine.id == id)
                    .map_or_else(
                        || id.to_string(),
                        |machine| machine.machine.name.to_string(),
                    )
            })
            .collect();
        Ok::<_, Error>((on, silent))
    })?;
    let (removed, silent) = removed;
    out.reply(
        &json!({ "volume": name, "servers": removed, "unanswered": silent }),
        || {
            crate::ui::stream(format_args!(
                "Deleted {name} on {removed}. Its data waits in the Trash for 7 days."
            ));
            if !silent.is_empty() {
                crate::ui::note(format_args!(
                    "{} didn't answer, so any copy there stays. Run this again once it's back.",
                    silent.join(", ")
                ));
            }
        },
    )
    .map_err(Into::into)
}

/// Why `volume rm` keeps the Volume before it asks: a running Service still mounts it, or
/// a Mirror still copies it.
fn removal_refusal(volume: &Located, mirrors: &[String]) -> Result<(), Error> {
    let name = &volume.name;
    if let Some(first) = volume.mounts.first() {
        return Err(Error::conflict(format!(
            "{} still mounts {name}. Remove it and deploy first. Nothing changed.",
            volume.services()
        ))
        .hint(Hint::Next(format!("ployz service rm {}", first.service))));
    }
    if let [server, ..] = mirrors {
        return Err(Error::conflict(format!(
            "{name} has a Mirror on {}. Remove it first. Nothing changed.",
            mirrors.join(", ")
        ))
        .hint(Hint::Next(format!(
            "ployz volume mirror rm {name}-{server}"
        ))));
    }
    Ok(())
}

#[cfg(test)]
#[path = "volume_tests.rs"]
mod tests;
