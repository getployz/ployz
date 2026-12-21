//! `ployz env`: an Environment is its Namespace on the Servers, `{project}--{environment}`,
//! so it exists while a Service runs or is staged in it. `ls` lists them, `new` says how
//! to start one, and `rm` stages removing every Service in one for a deploy to ship.

pub(super) mod pr;
pub(super) mod sync;

use super::place;
use super::place::project_arg;
use clap::{ArgMatches, Command};

use ployz_core::Hint;
use serde_json::json;

use super::Error;

use super::deploy;
use crate::cli::{base, positional, repeated, switch, value};
use crate::ui::{self, Answer, Done};

pub(super) fn group(command: Command) -> Command {
    command.about("Manage Environments")
}

pub(super) fn new_command(command: Command) -> Command {
    command
        .about("Say how to start an Environment: stage its first Service")
        .long_about(
            "An Environment starts with its first Service: ployz service add web --env \
             staging --image IMAGE, then ployz deploy --env staging. This command stages \
             nothing.",
        )
        .arg(positional("name", true).help("The new Environment's name, unique in the Project"))
        .arg(project_arg())
}

/// Refuse to make an empty Environment, which nothing on the Servers or in staging holds,
/// and say how to start one.
pub(super) fn new(root: &ArgMatches, _out: Answer) -> Result<Done, Error> {
    let leaf = super::leaf_matches(root);
    let typed = leaf.get_one::<String>("name").cloned().unwrap_or_default();
    let name = crate::scope::environment_name(typed).map_err(Error::from)?;
    let project = crate::scope::Scope::flags(leaf)?.at().project;
    let flags = match &project {
        Some(project) => format!("--project {project} --env {name}"),
        None => format!("--env {name}"),
    };
    Err(Error::coded(
        ployz_core::RpcErrorCode::Unsupported,
        format!(
            "An Environment starts with its first Service, so {name} can't be made empty; nothing was staged."
        ),
    )
    .hint(Hint::Next(format!(
        "ployz service add web {flags} --image IMAGE, then ployz deploy {flags}"
    ))))
}

pub(super) fn ls_command(command: Command) -> Command {
    base(
        command,
        "List the Environments the Servers run or this computer stages",
    )
    .arg(project_arg().help("Only this Project's"))
}

/// Every Environment, by Project.
pub(super) fn ls(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let only = crate::scope::Scope::flags(super::leaf_matches(root))?
        .at()
        .project;
    super::runtime()?.block_on(async {
        let (listed, gaps) = super::authoring::environments(root).await?;
        let listed: Vec<_> = (listed.into_iter())
            .filter(|listed| match (&listed.place, &only) {
                (ployz_core::Place::Environment { project, .. }, Some(only)) => project == only,
                (_, Some(_)) => false,
                (_, None) => true,
            })
            .collect();
        let mut table = crate::ui::Table::new(
            ["PROJECT", "ENVIRONMENT", "NAMESPACE", "STATE"],
            "No Environment runs or is staged yet.",
        );
        for listed in &listed {
            let (project, environment) = match &listed.place {
                ployz_core::Place::Environment {
                    project,
                    environment,
                    ..
                } => (project.to_string(), environment.to_string()),
                ployz_core::Place::Preview { .. }
                | ployz_core::Place::System
                | ployz_core::Place::Bare { .. } => ("-".into(), "-".into()),
            };
            let state = if listed.running { "running" } else { "staged" };
            table.row([
                project,
                environment,
                listed.namespace.to_string(),
                state.into(),
            ]);
        }
        Ok(out.fanout("environments", &listed, &gaps, || crate::ui::rows(&table))?)
    })
}

pub(super) fn default_command(command: Command) -> Command {
    command
        .about("Make an Environment the Project's Default Environment")
        .arg(positional("name", true).help("The Environment to make the Default"))
        .arg(project_arg())
}

pub(super) fn asks_command(command: Command) -> Command {
    command
        .about("Show or change what an agent's deploys ask a person first")
        .long_about(
            "Show or change an Environment's two settings for agents. Agent deploys: \
             every deploy an agent makes asks a person first, or runs. Destructive \
             deploys: an agent's deploy that removes a Service or deletes Volume data asks \
             a person first, or runs. Your own deploys and CI keys never ask. A setting \
             the Environment doesn't set follows the Organization's; organization sets it \
             back to that. Example: ployz env asks staging --agent-deploys allow",
        )
        .arg(
            positional("name", false)
                .help("The Environment [default: the Project's Default Environment]"),
        )
        .arg(project_arg())
        .arg(ask_or_allow("agent-deploys").help("Whether an agent's deploys ask a person first"))
        .arg(
            ask_or_allow("destructive-deploys")
                .help("Whether an agent's deploys that destroy something ask a person first"),
        )
}

fn ask_or_allow(id: &'static str) -> clap::Arg {
    value(id, None)
        .value_name("ask|allow|organization")
        .value_parser(["ask", "allow", "organization"])
}

pub(super) fn region_command(command: Command) -> Command {
    place::scoped(
        command
            .about(
                "Set the region an Environment's Services run in: the value of a Server's region label",
            )
            .override_usage("ployz env region [OPTIONS] <REGION>"),
    )
    .arg(
        positional("region", true)
            .help("Run its Services on the Servers in this region, for example fsn or default"),
    )
}

pub(super) fn rm_command(command: Command) -> Command {
    base(
        command,
        "Stage removing every Service in an Environment; ployz deploy removes them",
    )
    .long_about(
        "Stage removing every Service in an Environment, and drop its drafts. Nothing \
         stops until ployz deploy --env NAME. Its Volumes keep their data. It asks you to \
         type the Environment's name; without a terminal, pass --yes.",
    )
    .arg(positional("name", true).help("The Environment to remove"))
    .arg(project_arg())
    .arg(crate::cli::yes("Stage the removal without asking"))
}

/// Stage removing every Service that runs in an Environment, and drop its drafts.
pub(super) fn rm(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let leaf = super::leaf_matches(root);
    let typed = leaf.get_one::<String>("name").cloned().unwrap_or_default();
    let name = crate::scope::environment_name(typed).map_err(Error::from)?;
    super::runtime()?.block_on(async {
        let authoring = super::authoring::Authoring::open_named(root, name.clone()).await?;
        let namespace = authoring.namespace.clone();
        let base = authoring.base();
        let running: Vec<(ployz_core::ServiceId, ployz_core::ServiceName)> = (base.services())
            .map(|(id, name, _)| (id, name.clone()))
            .collect();
        let drafts: Vec<ployz_core::ServiceName> = (authoring.staged().await?.new_services().iter())
            .map(|draft| draft.name.clone())
            .collect();
        let plan = removal(
            &namespace,
            authoring.live.complete(),
            authoring.new,
            running.len(),
            drafts.len(),
        )
        .map_err(|refused| refused.hint(crate::cli::Rerun::again(root)))?;
        if plan == Removal::Forget {
            let forgot = authoring.staging.forget_if_empty(&namespace).await?;
            let said = match forgot {
                true => format!("Forgot {namespace}: nothing ran or was staged there."),
                false => format!(
                    "Nothing runs in {namespace}, but changes to Services no longer there are still staged; ployz discard drops them."
                ),
            };
            return Ok(out.done(
                &json!({ "namespace": namespace, "removing": [], "dropped": [], "forgot": forgot }),
                said,
            )?);
        }
        let names: Vec<&ployz_core::ServiceName> =
            running.iter().map(|(_, name)| name).chain(&drafts).collect();
        if !crate::yes::said(leaf) {
            ui::note(match running.is_empty() {
                true => format!("The drafts {} will be dropped from {namespace}.", super::joined(&names)),
                false => format!(
                    "{} will be removed from {namespace} at the next deploy. Their Volumes keep their data.",
                    super::joined(&names)
                ),
            });
            ui::input(
                &format!("Type {name} to stage removing it"),
                |answer: &str| match answer == name.as_str() {
                    true => Ok(()),
                    false => Err(format!("Type {name} exactly, or press Ctrl-C to stop.")),
                },
                |unasked| {
                    Error::coded(
                        ployz_core::RpcErrorCode::ConfirmationRequired,
                        format!(
                            "Removing {namespace} needs you to type its name ({unasked}). Nothing was staged."
                        ),
                    )
                    .hint(crate::cli::Rerun::again(root).switch("yes"))
                },
                "Nothing was staged.",
            )?;
        }
        authoring
            .staging
            .update(&namespace, |patch| {
                for draft in &drafts {
                    patch.drop_new(draft);
                }
                for (id, name) in &running {
                    patch.remove(*id, name.clone());
                }
                Ok::<_, Error>(())
            })
            .await?;
        let deploy = match namespace.place() {
            ployz_core::Place::Environment { project, environment, .. } => {
                format!("ployz deploy --project {project} --env {environment}")
            }
            ployz_core::Place::Preview { .. }
            | ployz_core::Place::System
            | ployz_core::Place::Bare { .. } => "ployz deploy".into(),
        };
        let said = match (running.is_empty(), authoring.staging.proposes()) {
            (true, _) => format!("Dropped the drafts staged in {namespace}."),
            (false, true) => format!(
                "Proposed removing {} from {namespace}; a person stages it in Ployz Cloud.",
                super::joined(&names)
            ),
            (false, false) => format!(
                "Staged removing {} from {namespace}. {deploy} removes them.",
                super::joined(&names)
            ),
        };
        Ok(out.done(
            &json!({
                "namespace": namespace,
                "removing": running.iter().map(|(_, name)| name).collect::<Vec<_>>(),
                "dropped": drafts,
            }),
            said,
        )?)
    })
}

pub(super) fn restore_command(command: Command) -> Command {
    command
        .about("Restore an Environment from Trash")
        .long_about(
            "Restore an Environment someone removed, while it is in Trash. Its \
             configuration and history come back; deploy it to run its Services again.",
        )
        .arg(positional("name", true).help("The Environment to restore"))
        .arg(project_arg())
}

/// What `env rm` does in an Environment.
#[derive(Debug, PartialEq, Eq)]
enum Removal {
    /// Nothing runs or is staged to start: forget its empty staging.
    Forget,
    /// Stage removing what runs and drop the drafts.
    Stage,
}

/// What `env rm` does, from whether every Server answered, whether the Environment is new
/// (nothing runs or is staged), and how many Services run and drafts are staged there.
///
/// # Errors
/// `conflict` when a Server didn't answer, since what only it runs would stay; `not_found`
/// when nothing runs or is staged.
fn removal(
    namespace: &ployz_core::Namespace,
    complete: bool,
    new: bool,
    running: usize,
    drafts: usize,
) -> Result<Removal, Error> {
    if !complete {
        return Err(Error::conflict(format!(
            "Not every Server answered, so Ployz can't list everything in {namespace}; nothing was staged."
        )));
    }
    if new {
        return Err(
            Error::not_found(format!("Nothing runs or is staged in {namespace}."))
                .hint(Hint::Next("ployz env ls".into())),
        );
    }
    Ok(match running + drafts {
        0 => Removal::Forget,
        _ => Removal::Stage,
    })
}

pub(super) fn sync_command(command: Command) -> Command {
    place::scoped(
        command
            .about("Bring another Environment's changes into this one")
            .long_about(
                "List what another Environment of the Project (--from) changed compared with \
                 this one, ask once, then stage those changes here. Nothing is removed or \
                 deployed. Sizing, domains, generated addresses, the Git branch and Volume \
                 data stay each Environment's own. A secret comes by name, Not set unless \
                 --value gives it one. A change that moved since the list stays out and is \
                 listed. Example: ployz env sync --from \
                 fix-api --env production --skip api.env.DEBUG",
            ),
    )
    .arg(
        value("from", None)
            .value_name("ENV")
            .required(true)
            .help("The Environment whose changes come in"),
    )
    .arg(repeated("only").value_name("ROW").help(
        "Sync only this change (web.image), or every change under a prefix (web, web.env); repeatable",
    ))
    .arg(
        repeated("skip")
            .value_name("ROW")
            .help("Leave out this change, or every change under a prefix; repeatable"),
    )
    .arg(repeated("value").value_name("ROW").help(
        "Give a new secret its value, read as one line of stdin per --value, in order; repeatable",
    ))
    .arg(switch("plan", None).help("List the changes; sync nothing"))
    .arg(
        switch("yes", Some('y'))
            .conflicts_with("plan")
            .help("Sync without asking"),
    )
}

pub(super) fn shutdown_command(command: Command) -> Command {
    deploy::following(
        base(
            command,
            "Take an Environment off the Servers, keeping its configuration",
        )
        .long_about(
            "Take an Environment, such as a PR Environment, off the Servers: a removal \
                 Deployment stops its Services and deletes its deployed Volumes, once you \
                 say yes. Its configuration and history stay, and pushes \
                 leave it off; `ployz deploy --env NAME` turns it back on.",
        )
        .arg(positional("name", true).help("The Environment to take off the Servers"))
        .arg(project_arg())
        .arg(crate::cli::yes("Delete its Volumes' data without asking"))
        .arg(crate::cli::reviewed_version()),
    )
}

pub(super) fn pr_command(command: Command) -> Command {
    command
        .about("Show or change what a repository's previews copy, where they run and how many")
        .long_about(
            "Show the Project's PR plans, or change one. A pull request's preview is a copy \
                     of the start-from Environment with empty data, running the pull \
                     request's commit. While previews are on, changing what they copy or \
                     where they run signs their rule again with this device's key. Turn \
                     previews on with ployz preview on.",
        )
        .arg(
            positional("repository", false)
                .help("The repository, like acme/app [default: the Project's only one]"),
        )
        .arg(project_arg())
        .arg(
            value("from", None)
                .value_name("ENV")
                .help("The Environment its previews copy"),
        )
        .arg(super::preview::servers_arg())
        .arg(super::preview::limit_arg())
        .arg(crate::cli::yes("Sign without asking"))
}

#[cfg(test)]
mod tests {
    use super::{Removal, removal};

    #[test]
    fn env_rm_refuses_a_partial_view_before_anything_else() {
        let staging = ployz_core::Namespace::parse("shop--staging").unwrap();
        let code = |result: Result<Removal, super::Error>| {
            result.map_err(|refused| refused.report().code.as_str().to_owned())
        };
        for (complete, new, running, drafts, want) in [
            (false, false, 2, 1, Err("conflict")),
            (false, true, 0, 0, Err("conflict")),
            (true, true, 0, 0, Err("not_found")),
            (true, false, 0, 0, Ok(Removal::Forget)),
            (true, false, 0, 1, Ok(Removal::Stage)),
            (true, false, 2, 0, Ok(Removal::Stage)),
        ] {
            assert_eq!(
                code(removal(&staging, complete, new, running, drafts)),
                want.map_err(str::to_owned),
                "{complete} {new} {running} {drafts}"
            );
        }
    }
}
