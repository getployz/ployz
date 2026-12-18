//! `ployz deploy` and `ployz deployment`: ship an Environment from the Config Store,
//! and read, redeploy, start and cancel its Deployments. Cloud's runner runs a
//! Deployment admitted over HTTPS, and `deploy` follows it until it ends. With the
//! hidden in-process Store this CLI is the Deployment's runner: it claims it,
//! prepares and confirms it on the Cluster, and records what happened.

use super::place::scoped;

use clap::{Arg, ArgAction, Command, ValueHint};

use crate::cli::{base, positional, switch, value};

pub(super) fn deploy_command(command: Command) -> Command {
    following(
        scoped(base(
            command,
            "Deploy everything staged and follow the Deployment",
        ))
        .arg(
            positional("service", false)
                .action(ArgAction::Append)
                .help("Deploy only these Services [default: every Service]"),
        )
        .arg(switch("plan", None).visible_alias("dry-run").help(
            "Show what would deploy, whether you may deploy it here, and whether it \
                     turns on automatic deploys; run nothing",
        ))
        .arg(
            switch("latest", None)
                .requires("service")
                .conflicts_with_all([
                    "plan",
                    "skip-deploy",
                    "no-prune",
                    "recreate",
                    "prune",
                    "image",
                    "var",
                    "start-command",
                    "forget-older",
                    "upload",
                ])
                .help(
                    "Deploy these Services as last saved, at their Git branch's newest commit \
                     or what their image tag points to now. Staged changes stay staged",
                ),
        )
        .arg(
            switch("skip-deploy", None)
                .conflicts_with_all(["service", "plan", "upload", "events", "detach"])
                .help("Save everything staged for the next deploy instead of deploying it"),
        )
        .arg(
            switch("no-prune", None)
                .conflicts_with_all(["service", "skip-deploy", "prune"])
                .help(
                    "Keep Services running in the Environment that it doesn't hold. A deploy of \
                     every Service removes them by default",
                ),
        )
        .arg(
            switch("recreate", None)
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help(
                    "Replace every running container of the Services this deploy ships, even \
                     one whose settings are unchanged, so each Server admits and addresses it \
                     again",
                ),
        )
        // Hidden: kept so older scripts still run; a deploy of every Service prunes
        // without them.
        .arg(
            switch("prune", None)
                .conflicts_with_all(["service", "plan", "skip-deploy"])
                .hide(true),
        )
        .arg(crate::cli::yes(
            "Sign every change without asking, and delete the data of any Volume this \
             deploy deletes. Prints what it signs",
        ))
        .arg(
            crate::cli::repeated("image")
                .value_name("SERVICE=IMAGE")
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help(
                    "Run SERVICE from IMAGE and save it to its settings. A CI key signs this, \
                     --var and --start-command",
                ),
        )
        .arg(
            crate::cli::repeated("var")
                .value_name("SERVICE.NAME=VALUE")
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help("Set a variable of SERVICE and save it to its settings"),
        )
        .arg(
            crate::cli::repeated("start-command")
                .value_name("SERVICE=COMMAND")
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help("Set SERVICE's start command and save it to its settings"),
        )
        .arg(
            switch("forget-older", None)
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help(
                    "Have every server refuse a new container of an older version of what \
                     this deploy signs when it opens a secret, mounts a volume, pulls its image \
                     with a login or reaches its server. Running containers keep running. \
                     Automatic deploy rules for these services stop, and Ployz Cloud can't \
                     move or drain the containers a rule built, until you approve the rule \
                     again",
                ),
        )
        .arg(
            value("at", None)
                .value_name("VERSION")
                .requires("service")
                .conflicts_with_all([
                    "plan",
                    "skip-deploy",
                    "no-prune",
                    "recreate",
                    "prune",
                    "image",
                    "var",
                    "start-command",
                    "forget-older",
                    "upload",
                ])
                .help(
                    "Deploy the Service at this commit, by its SHA or first digits, or at \
                     this digest of its image, like sha256:…. Staged changes stay staged",
                ),
        )
        .arg(
            switch("show-signed", None)
                .conflicts_with_all(["plan", "skip-deploy", "upload"])
                .help("Print every detail and the exact text your key signs"),
        )
        .arg(crate::cli::reviewed_version().hide(true))
        .arg(crate::cli::approve())
        .arg(crate::cli::no_wait())
        .arg(
            value("message", None)
                .value_name("TEXT")
                .help("Say what this Deploy ships; shown on the Deployment"),
        ),
    )
    .arg(
        value("upload", None)
            .value_name("DIR")
            .value_hint(ValueHint::DirPath)
            .hide(true)
            .help("Build Services without a source of their own from DIR"),
    )
}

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
    scoped(command.about("List Deployments, newest first"))
        .arg(
            value("limit", None)
                .value_parser(clap::value_parser!(usize))
                .help("At most this many, 1-100 [default: 20]"),
        )
        .arg(value("cursor", None).help("The next_cursor of the previous page"))
        .arg(
            value("service", None)
                .value_name("SERVICE")
                .help("Only Deployments that ship this Service"),
        )
}

pub(super) fn show_command(command: Command) -> Command {
    scoped(command.about("Show a Deployment with its Deploy Preview and Node Outcomes")).arg(id())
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
