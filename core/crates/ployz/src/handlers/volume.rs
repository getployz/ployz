//! Authored Volumes in the Config Store: add, list, inspect and remove. Every change
//! is staged in Working State until a Deploy ships it. Mount one into a Service with
//! `volume add --mount` or `set SERVICE.mounts.VOLUME=/PATH`; `unset` detaches it and
//! keeps its data. Only a Deploy of a removed, deployed Volume deletes data, and it
//! asks a person first.

use clap::{ArgAction, Command};
use ployz_core::ProvisionedVolumeMaximumBytes;
use ployz_core::cloud_contract::MIN_MANAGED_VOLUME_BYTES;

use super::place;
use crate::cli::{base, positional, switch, value};

pub(super) mod backup;
pub(crate) mod mirror;
pub(super) mod snapshot;
pub(crate) mod trash;

pub(super) fn group(command: Command) -> Command {
    base(command, "Manage Volumes")
}

pub(super) fn add_command(command: Command) -> Command {
    storage_flags(place::scoped(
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
