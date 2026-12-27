//! `ployz deploy`: ship an Environment's staged Patch, with any inline changes and newer
//! digests of the tags it runs, signed by this Device and rolled out under a Deploy lease
//! on each Server it touches. `ployz deployment` is Cloud's record of Deployments.

pub(super) mod lost;
mod on_push;
pub(super) mod run;

use super::place::scoped;

use clap::{Arg, ArgAction, Command, ValueHint};

use crate::cli::{base, positional, switch, value};

pub(super) fn deploy_command(command: Command) -> Command {
    scoped(base(
        command,
        "Deploy what is staged, with newer images for tags",
    ))
    .arg(
        positional("service", false)
            .action(ArgAction::Append)
            .help("Deploy only these Services, by name or Service ID [default: every Service]"),
    )
    .arg(
        switch("plan", None)
            .visible_alias("dry-run")
            .help("Show what would deploy, step by step; change nothing"),
    )
    .arg(crate::cli::yes(
        "Remove the Services this deploy removes without asking",
    ))
    .arg(
        crate::cli::repeated("image")
            .value_name("SERVICE=IMAGE")
            .help("Run SERVICE from IMAGE, in this deploy alone; nothing stays staged"),
    )
    .arg(
        crate::cli::repeated("var")
            .value_name("SERVICE.NAME=VALUE")
            .help("Set a variable of SERVICE, in this deploy alone"),
    )
    .arg(
        crate::cli::repeated("start-command")
            .value_name("SERVICE=COMMAND")
            .help("Set SERVICE's start command, in this deploy alone"),
    )
    // Every deploy pins each tag's newest image, so the old `--latest` asks for nothing more.
    .arg(switch("latest", None).hide(true))
    .args(UNBUILT.map(|(id, value)| match value {
        Some(value) => super::unavailable::unbuilt_value(id, value),
        None => super::unavailable::unbuilt_switch(id),
    }))
}

/// Flags of the Config Store's `deploy` this one doesn't run yet. A deploy runs in this
/// process, so it can't detach, and nothing it signs carries a message.
pub(super) const UNBUILT: [(&str, Option<&str>); 10] = [
    ("skip-deploy", None),
    ("no-prune", None),
    ("recreate", None),
    ("forget-older", None),
    ("no-wait", None),
    ("detach", None),
    ("at", Some("VERSION")),
    ("approve", Some("HOW")),
    ("message", Some("TEXT")),
    ("events", Some("FILE")),
];

/// `--events` and `--detach`, for every command that queues a Deployment and follows it.
pub(super) fn following(command: Command) -> Command {
    command.arg(events_arg()).arg(
        switch("detach", None)
            .conflicts_with("events")
            .help("Return the queued Deployment at once instead of following it"),
    )
}

/// `--events FILE`, for a command that follows its Deployments to the end.
pub(super) fn events_arg() -> Arg {
    value("events", None)
        .value_name("FILE")
        .value_hint(ValueHint::FilePath)
        .help("Also write progress to FILE as NDJSON")
}

pub(super) fn deployment_group(command: Command) -> Command {
    command.about("Read, follow, redeploy, start and cancel Deployments")
}

pub(super) fn approval_group(command: Command) -> Command {
    command.about("Follow requests waiting for a person's approval")
}

pub(super) fn approval_wait_command(command: Command) -> Command {
    command
        .about("Wait for a person to approve a request, then follow it")
        .long_about(
            "Wait for a person to approve a request that stopped at its link, such as a \
             deploy run with --no-wait or a removal an agent asked for. A deploy is then \
             followed as deploy does; anything else runs in Ployz Cloud. Only the sign-in or \
             token that asked can wait on it.",
        )
        .arg(
            positional("id", true)
                .help("The approval's ID, from the command that printed its link"),
        )
}

pub(super) fn ls_command(command: Command) -> Command {
    scoped(base(
        command,
        "List the Deployments the Servers recorded, newest first",
    ))
    .arg(
        value("limit", None)
            .value_parser(clap::value_parser!(usize))
            .help("At most this many, 1-100 [default: 20]"),
    )
    .arg(
        value("service", None)
            .value_name("SERVICE")
            .help("Only Deployments that ship this Service"),
    )
}

pub(super) fn show_command(command: Command) -> Command {
    scoped(base(
        command,
        "Show each copy a Deployment created, on which Server, and how it ended",
    ))
    .arg(
        positional("id", true)
            .help("The Deployment's ID, or the start of it, from ployz deployment ls"),
    )
}

pub(super) fn follow_command(command: Command) -> Command {
    scoped(command.about(
        "Follow an existing Deployment, or the one a push of a commit starts, until it ends",
    ))
    .arg(
        positional("id", false)
            .required_unless_present("commit")
            .help("The Deployment's ID, or its number in the Environment"),
    )
    .arg(
        value("commit", None)
            .value_name("SHA")
            .conflicts_with("id")
            .help(
                "Wait for the Deployment a push of this commit starts, by its full SHA, then \
                 follow it",
            ),
    )
}

pub(super) fn redeploy_command(command: Command) -> Command {
    following(scoped(base(
        command,
        "Deploy an ended Deployment's commit and settings again, and follow it. Redeploying \
         one older than a Deployment that ran rolls that back until the next deploy, so it \
         asks first. On Servers that enforce Device approval it also asks you to approve each \
         commit. A rollback that deletes Volume data asks too. --yes skips every ask. \
         Outside a terminal without --yes it fails with confirmation_required. When Ployz \
         Cloud asks a person to approve it, --approve link waits for their yes.",
    )))
    .arg(id())
    .arg(crate::cli::yes(
        "Roll back, approve the commits and delete Volume data without asking",
    ))
    .arg(crate::cli::approve())
    .arg(crate::cli::no_wait())
    .arg(crate::cli::reviewed_version().hide(true))
}

pub(super) fn start_command(command: Command) -> Command {
    following(scoped(base(
        command,
        "Hand a queued Deployment to a runner now, and follow it",
    )))
    .arg(id())
}

pub(super) fn cancel_command(command: Command) -> Command {
    scoped(command.about("Cancel a Deployment: a queued one never runs, a running one stops"))
        .arg(id())
}

fn id() -> clap::Arg {
    positional("id", true).help("The Deployment's ID, or its number in the Environment")
}
