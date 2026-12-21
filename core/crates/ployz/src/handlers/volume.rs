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
use crate::cli::{base, positional, switch, value};
use crate::ui::{Answer, Done};

pub(super) mod backup;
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
    storage_flags(place::scoped(command.about(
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
    place::scoped(
        command.about("Remove a Volume and detach it; a Deploy of the removal deletes its data"),
    )
    .arg(positional("volume", true).help("Volume name"))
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
