//! `ployz config`: a Service's config files, each mounted read-only at a path in its
//! containers. Each change stages the Service's files and mounts, which `ployz deploy`
//! signs with every byte, the same edits the dashboard's config files section stages.

use std::path::PathBuf;

use clap::{ArgMatches, Command};
use ployz_core::config::FileMode;
use ployz_core::{
    ConfigMount, ConfigSpec, ContainerPath, Hint, RequestedServiceSpec, ServiceConfigGraph,
};
use serde::Serialize;
use serde_json::json;

use super::authoring::Authoring;
use super::config::{Current, current};
use super::{Error, leaf_matches, place, runtime};
use crate::cli::{base, positional, switch, value};
use crate::ui::{self, Answer, Done, Fields, Table};

/// The most a config file holds. A Patch carries a file's bytes as a JSON array, up to four
/// bytes each, and a replaced file twice, so one at this size still fits Ployz Cloud's
/// 256 KiB draft inbox (`MAX_PATCH_BYTES` in the dashboard's drafts.server.ts).
pub(super) const MAX_FILE: usize = 24 * 1024;

pub(super) fn group(command: Command) -> Command {
    base(
        command,
        "Manage a Service's config files: text files mounted read-only in its containers",
    )
    .arg_required_else_help(true)
}

pub(super) fn create_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Add a config file to a Service, from --from or stdin; staged",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("file", true).help("File name, like app.toml"))
    .arg(from_arg())
    .arg(
        value("at", None)
            .value_name("PATH")
            .help("Absolute path it's mounted at in the containers [default: /FILE]"),
    )
    .args(owner_args())
}

pub(super) fn put_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Replace a config file's content, from --from or stdin; staged",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("file", true).help("File name"))
    .arg(from_arg())
}

fn from_arg() -> clap::Arg {
    value("from", None)
        .value_name("PATH")
        .value_parser(clap::value_parser!(PathBuf))
        .help("Read the content from PATH instead of stdin; - is stdin")
}

fn owner_args() -> [clap::Arg; 4] {
    [
        value("mode", None)
            .value_name("OCTAL")
            .value_parser(|mode: &str| {
                FileMode::parse(mode).map_err(|_| "Use an octal mode from 0000 to 0777, like 0644")
            })
            .help("Permission bits [default: 0444]"),
        switch("executable", None)
            .conflicts_with("mode")
            .help("Shorthand for --mode 0555"),
        id_flag("uid", "Owning user ID [default: 0]"),
        id_flag("gid", "Owning group ID [default: 0]"),
    ]
}

pub(super) fn inspect_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Show a config file's text and where it's mounted",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("file", true).help("File name"))
}

pub(super) fn list_command(command: Command) -> Command {
    place::scoped(base(command, "List config files and where each is mounted"))
        .arg(positional("service", false).help("Only this Service's files"))
}

pub(super) fn rename_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Rename a config file; its content and mounts stay",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("file", true).help("File name"))
    .arg(positional("name", true).help("Its new name"))
}

pub(super) fn delete_command(command: Command) -> Command {
    place::scoped(base(command, "Remove a config file and its mounts; staged"))
        .arg(positional("service", true).help("Service name"))
        .arg(positional("file", true).help("File name"))
}

/// `config rm-file`, from when a Config was a folder: hidden, and pointing at `config rm`.
pub(super) fn remove_file_command(command: Command) -> Command {
    place::scoped(base(command, "Replaced by ployz config rm SERVICE FILE"))
        .hide(true)
        .arg(crate::cli::trailing("args"))
}

pub(super) fn remove_file(_root: &ArgMatches, _out: Answer) -> Result<Done, Error> {
    Err(Error::usage(
        "ployz config rm-file is now ployz config rm, which takes the Service and the file.",
    )
    .hint(Hint::Next("ployz config rm SERVICE FILE".into())))
}

pub(super) fn mount_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Mount a config file at one more path; staged",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("file", true).help("File name"))
    .arg(positional("path", true).help("Absolute path, like /etc/nginx/nginx.conf"))
    .args(owner_args())
}

pub(super) fn unmount_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Stop mounting a config file at a path, or anywhere; staged",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("file", true).help("File name"))
    .arg(positional("path", false).help("The path to unmount [default: every one]"))
}

fn id_flag(name: &'static str, help: &'static str) -> clap::Arg {
    value(name, None)
        .value_name("ID")
        .value_parser(clap::value_parser!(u32))
        .help(help)
}

/// One config file as `ls` and `inspect` show it.
#[derive(Serialize)]
struct Shown {
    service: String,
    file: String,
    bytes: usize,
    mounts: Vec<ConfigMount>,
    /// The file's text, for `inspect`; `None` when its bytes aren't UTF-8.
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

fn arg(root: &ArgMatches, id: &str) -> String {
    leaf_matches(root)
        .get_one::<String>(id)
        .cloned()
        .unwrap_or_default()
}

/// A new file name, as the dashboard takes one.
fn new_name(typed: &str) -> Result<(), Error> {
    let mut chars = typed.chars();
    let first = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    let rest = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    match first && rest && typed.len() <= 128 {
        true => Ok(()),
        false => Err(Error::usage(format!(
            "{typed} isn't a config file name: use letters, digits, dots, hyphens and underscores, starting with a letter or digit."
        ))),
    }
}

fn path(typed: &str) -> Result<ContainerPath, Error> {
    ContainerPath::parse(typed).map_err(|_| {
        Error::usage(format!(
            "{typed} isn't an absolute path in the container, like /etc/app.toml."
        ))
    })
}

/// The mount `root`'s owner flags describe at `target`.
fn mount(root: &ArgMatches, file: &str, target: ContainerPath) -> ConfigMount {
    let matches = leaf_matches(root);
    let mode = match matches.get_flag("executable") {
        true => Some(0o555),
        false => matches
            .get_one::<FileMode>("mode")
            .map(|mode| mode.bits())
            .or(Some(0o444)),
    };
    ConfigMount {
        config_name: file.to_owned(),
        target: Some(target),
        uid: Some(u64::from(
            matches.get_one::<u32>("uid").copied().unwrap_or(0),
        )),
        gid: Some(u64::from(
            matches.get_one::<u32>("gid").copied().unwrap_or(0),
        )),
        mode,
    }
}

/// The file's content: `--from PATH`, else stdin.
fn content(root: &ArgMatches) -> Result<Vec<u8>, Error> {
    let from = leaf_matches(root).get_one::<PathBuf>("from");
    let bytes = match from {
        Some(path) if path.as_os_str() != "-" => {
            super::read_bounded(std::fs::File::open(path)?, MAX_FILE)?
        }
        _ => super::read_bounded(std::io::stdin().lock(), MAX_FILE)?,
    };
    bytes.ok_or_else(|| Error::usage("A config file holds at most 24 KiB."))
}

/// Refuse a file that uses `${{ }}`: Ployz doesn't fill those in for a config file yet, so
/// the app would read the reference, not the value.
pub(super) fn refuse_references(file: &str, content: &[u8]) -> Result<(), Error> {
    if !content.windows(3).any(|window| window == b"${{") {
        return Ok(());
    }
    Err(Error::coded(
        ployz_core::RpcErrorCode::Unsupported,
        format!(
            "{file} uses ${{{{ }}}}, which Ployz doesn't fill in for config files yet; nothing was staged."
        ),
    ))
}

/// Replace `spec`'s config files and mounts with what `edit` makes of them.
fn files(
    spec: &mut RequestedServiceSpec,
    edit: impl FnOnce(&mut Vec<ConfigSpec>, &mut Vec<ConfigMount>) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut configs = spec.configs().to_vec();
    let mut mounts = spec.config_mounts().to_vec();
    edit(&mut configs, &mut mounts)?;
    let name = spec.name.clone();
    let graph = ServiceConfigGraph::parse(configs, mounts).map_err(|error| {
        Error::caused(
            ployz_core::RpcErrorCode::Conflict,
            format!("{name}'s config files don't match their mounts."),
            error,
        )
    })?;
    spec.set_config_graph(graph).map_err(|error| {
        Error::caused(
            ployz_core::RpcErrorCode::Conflict,
            format!("{name} already mounts something at that path."),
            error,
        )
    })
}

fn missing(service: &str, file: &str) -> Error {
    Error::not_found(format!("{service} has no config file {file}."))
        .hint(Hint::Inspect(format!("ployz config ls {service}")))
}

/// Stage what `edit` does to `service`'s config files and mounts.
async fn stage(
    root: &ArgMatches,
    out: Answer,
    service: &str,
    said: &str,
    mut edit: impl FnMut(&mut Vec<ConfigSpec>, &mut Vec<ConfigMount>) -> Result<(), Error>,
) -> Result<Done, Error> {
    let authoring = Authoring::open(root).await?;
    let base = authoring.base();
    authoring
        .staging
        .update(&authoring.namespace, |patch| {
            let named = authoring.named(&base, patch, service)?;
            Authoring::reshape(patch, named, "config files", |spec| files(spec, &mut edit))
        })
        .await?;
    Ok(out.done(
        &json!({ "namespace": authoring.namespace, "service": service, "staged": said, "proposed": authoring.staging.proposes() }),
        authoring.said_staged(said),
    )?)
}

pub(super) fn create(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let (service, file) = (arg(root, "service"), arg(root, "file"));
    new_name(&file)?;
    let at = leaf_matches(root)
        .get_one::<String>("at")
        .cloned()
        .unwrap_or_else(|| format!("/{file}"));
    let mounted = mount(root, &file, path(&at)?);
    let bytes = content(root)?;
    refuse_references(&file, &bytes)?;
    runtime()?.block_on(stage(
        root,
        out,
        &service,
        &format!("{file} for {service}, mounted at {at}"),
        |configs, mounts| {
            if configs.iter().any(|config| config.name == file) {
                return Err(Error::conflict(format!(
                    "{service} already has a config file {file}."
                ))
                .hint(Hint::Next(format!("ployz config put {service} {file}"))));
            }
            configs.push(ConfigSpec {
                name: file.clone(),
                content: bytes.clone(),
            });
            mounts.push(mounted.clone());
            Ok(())
        },
    ))
}

pub(super) fn put(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let (service, file) = (arg(root, "service"), arg(root, "file"));
    let bytes = content(root)?;
    refuse_references(&file, &bytes)?;
    runtime()?.block_on(stage(
        root,
        out,
        &service,
        &format!("{service}'s {file}"),
        |configs, _| {
            let config = (configs.iter_mut())
                .find(|config| config.name == file)
                .ok_or_else(|| {
                    missing(&service, &file)
                        .hint(Hint::Next(format!("ployz config add {service} {file}")))
                })?;
            config.content.clone_from(&bytes);
            Ok(())
        },
    ))
}

pub(super) fn rename(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let (service, file, name) = (arg(root, "service"), arg(root, "file"), arg(root, "name"));
    new_name(&name)?;
    runtime()?.block_on(stage(
        root,
        out,
        &service,
        &format!("{service}'s {file} as {name}"),
        |configs, mounts| {
            if configs.iter().any(|config| config.name == name) {
                return Err(Error::conflict(format!(
                    "{service} already has a config file {name}."
                )));
            }
            // Out and back at the end, as the staged edits land.
            let at = (configs.iter())
                .position(|config| config.name == file)
                .ok_or_else(|| missing(&service, &file))?;
            let mut config = configs.remove(at);
            config.name.clone_from(&name);
            configs.push(config);
            for mount in mounts.iter_mut().filter(|mount| mount.config_name == file) {
                mount.config_name.clone_from(&name);
            }
            Ok(())
        },
    ))
}

pub(super) fn delete(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let (service, file) = (arg(root, "service"), arg(root, "file"));
    runtime()?.block_on(stage(
        root,
        out,
        &service,
        &format!("removing {file} from {service}"),
        |configs, mounts| {
            let before = configs.len();
            configs.retain(|config| config.name != file);
            if configs.len() == before {
                return Err(missing(&service, &file));
            }
            mounts.retain(|mount| mount.config_name != file);
            Ok(())
        },
    ))
}

pub(super) fn mount_file(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let (service, file, at) = (arg(root, "service"), arg(root, "file"), arg(root, "path"));
    let mounted = mount(root, &file, path(&at)?);
    runtime()?.block_on(stage(
        root,
        out,
        &service,
        &format!("{service}'s {file} at {at}"),
        |configs, mounts| {
            if !configs.iter().any(|config| config.name == file) {
                return Err(missing(&service, &file));
            }
            mounts.push(mounted.clone());
            Ok(())
        },
    ))
}

pub(super) fn unmount(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let (service, file) = (arg(root, "service"), arg(root, "file"));
    let at = leaf_matches(root)
        .get_one::<String>("path")
        .map(|at| path(at))
        .transpose()?;
    let said = match &at {
        Some(at) => format!("unmounting {service}'s {file} from {at}"),
        None => format!("unmounting {service}'s {file}"),
    };
    runtime()?.block_on(stage(root, out, &service, &said, |configs, mounts| {
        if !configs.iter().any(|config| config.name == file) {
            return Err(missing(&service, &file));
        }
        let before = mounts.len();
        mounts.retain(|mount| {
            mount.config_name != file
                || at
                    .as_ref()
                    .is_some_and(|at| mount.target.as_ref() != Some(at))
        });
        if mounts.len() == before {
            return Err(Error::not_found(match &at {
                Some(at) => format!("{service}'s {file} isn't mounted at {at}."),
                None => format!("{service}'s {file} isn't mounted anywhere."),
            }));
        }
        Ok(())
    }))
}

fn shown(service: &Current, config: &ConfigSpec, text: bool) -> Shown {
    Shown {
        service: service.name.to_string(),
        file: config.name.clone(),
        bytes: config.content.len(),
        mounts: (service.spec.config_mounts().iter())
            .filter(|mount| mount.config_name == config.name)
            .cloned()
            .collect(),
        text: text
            .then(|| String::from_utf8(config.content.clone()).ok())
            .flatten(),
    }
}

/// Where a file is mounted, as a person reads it.
fn targets(mounts: &[ConfigMount]) -> String {
    match mounts {
        [] => "not mounted".to_owned(),
        mounts => mounts
            .iter()
            .map(|mount| {
                mount
                    .target
                    .as_ref()
                    .map_or_else(|| format!("/{}", mount.config_name), ToString::to_string)
            })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

pub(super) fn list(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let only = leaf_matches(root).get_one::<String>("service").cloned();
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let patch = authoring.staged().await?;
        let services = current(&authoring.base(), &patch);
        if let Some(only) = &only
            && !services.iter().any(|service| service.name.as_str() == only)
        {
            return Err(Error::not_found(format!(
                "No Service {only} runs or is staged in {}.",
                authoring.namespace
            ))
            .hint(Hint::Inspect("ployz get".into())));
        }
        let files: Vec<Shown> = (services.iter())
            .filter(|service| {
                only.as_deref()
                    .is_none_or(|only| service.name.as_str() == only)
            })
            .flat_map(|service| {
                (service.spec.configs().iter()).map(move |config| shown(service, config, false))
            })
            .collect();
        let mut table = Table::new(
            ["SERVICE", "FILE", "MOUNTED AT", "SIZE"],
            format!(
                "No Service in {} has a config file yet.",
                authoring.namespace
            ),
        );
        for file in &files {
            table.row([
                file.service.clone(),
                ui::escaped(&file.file),
                ui::escaped(&targets(&file.mounts)),
                ployz_core::Bytes(file.bytes as u64).to_string(),
            ]);
        }
        Ok(out.fanout("configs", &files, &authoring.gaps(), || ui::rows(&table))?)
    })
}

pub(super) fn inspect(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let (service, file) = (arg(root, "service"), arg(root, "file"));
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let patch = authoring.staged().await?;
        let services = current(&authoring.base(), &patch);
        let held = (services.iter())
            .find(|held| held.name.as_str() == service)
            .ok_or_else(|| {
                Error::not_found(format!(
                    "No Service {service} runs or is staged in {}.",
                    authoring.namespace
                ))
                .hint(Hint::Inspect("ployz get".into()))
            })?;
        let config = (held.spec.configs().iter())
            .find(|config| config.name == file)
            .ok_or_else(|| missing(&service, &file))?;
        let shown = shown(held, config, true);
        Ok(out.fanout("config", &shown, &authoring.gaps(), || {
            let mut fields = Fields::new();
            fields.push("file", ui::escaped(&shown.file));
            fields.push("mounted at", ui::escaped(&targets(&shown.mounts)));
            fields.push("size", ployz_core::Bytes(shown.bytes as u64).to_string());
            ui::record(&fields);
            match &shown.text {
                Some(text) => ui::stream(ui::escaped(text)),
                None => ui::note("Its bytes aren't text, so they aren't shown."),
            }
        })?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::patch::{Edit, Patch};

    #[test]
    fn a_replaced_file_at_the_most_still_fits_ployz_clouds_draft_inbox() {
        // drafts.server.ts's MAX_PATCH_BYTES.
        const CLOUD_INBOX: usize = 256 * 1024;
        let mut patch = Patch::empty(ployz_core::Namespace::parse("shop--production").unwrap());
        patch.stage(
            ployz_core::ServiceId::parse("0123456789abcdef0123456789abcdef").unwrap(),
            ployz_core::ServiceName::parse("web").unwrap(),
            Edit::Config {
                name: "app.conf".into(),
                from: Some(vec![255; MAX_FILE]),
                to: Some(vec![254; MAX_FILE]),
            },
        );
        assert!(
            patch.to_json().len() < CLOUD_INBOX,
            "{}",
            patch.to_json().len()
        );
    }
}
