//! `ployz env`: Environments in the Config Store. `new` makes one Empty or as a Copy
//! of another, staged; `ls`, `default` and `rm` manage them, and `rm` is the one
//! teardown path. Each stands alone: `sync` brings another Environment's changes
//! into one when someone asks.

pub(super) mod pr;
pub(super) mod sync;

use super::place;
use super::place::project_arg;
use clap::{ArgMatches, Command};

use super::Error;

use super::deploy;
use crate::cli::{base, positional, repeated, switch, value};

pub(super) fn group(command: Command) -> Command {
    command.about("Manage Environments")
}

pub(super) fn new_command(command: Command) -> Command {
    command
        .about("Create an Environment: a copy of another, or empty")
        .long_about(
            "Create an Environment. With --from, it's a copy of that Environment: its \
             Services, Volumes, Configs, settings and plain variables arrive as staged \
             changes to review and deploy. Secrets arrive Not set, and each copy runs its \
             own Services with empty Volumes. Without --from, it starts empty. Example: \
             ployz env new staging --from production",
        )
        .arg(positional("name", true).help("The new Environment's name, unique in the Project"))
        .arg(project_arg())
        .arg(
            value("from", None)
                .value_name("ENV")
                .help("Copy this Environment of the Project [default: start empty]"),
        )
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
    deploy::following(
        base(
            command,
            "Remove an Environment: from the Servers first, then from Ployz",
        )
        .long_about(
            "Remove an Environment. If anything of it ran, a removal Deployment \
                         takes it off the Servers first, deleting its deployed Volumes; then \
                         it waits in Trash, where ployz env restore brings it back, until \
                         its configuration and history go for good. It lists what goes and \
                         asks first; without a terminal, pass --yes.",
        )
        .arg(positional("name", true).help("The Environment to remove"))
        .arg(project_arg())
        .arg(crate::cli::yes("Remove without asking"))
        .arg(crate::cli::reviewed_version()),
    )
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
