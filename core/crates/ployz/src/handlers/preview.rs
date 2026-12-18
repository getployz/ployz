use super::place::project_arg;

use clap::{Arg, ArgAction, Command};

use crate::cli::{positional, value, yes};

pub(super) fn group(command: Command) -> Command {
    command.about("List, deploy and close pull request previews")
}

fn repo_arg() -> Arg {
    value("repo", None)
        .value_name("REPOSITORY")
        .help("The repository, like acme/web [default: the Project's only one]")
}

fn number_arg() -> Arg {
    positional("number", true)
        .value_parser(clap::value_parser!(u64).range(1..))
        .help("The pull request's number")
}

pub(super) fn servers_arg() -> Arg {
    value("servers", None)
        .value_name("SERVER")
        .action(ArgAction::Append)
        .value_delimiter(',')
        .help("The Servers previews may run on, by name [default: those they run on now, else every Server that can hold one]")
}

pub(super) fn limit_arg() -> Arg {
    value("limit", None)
        .value_name("N")
        .value_parser(clap::value_parser!(u8).range(2..=12))
        .help("How many previews may be live at once, from 2 to 12")
}

pub(super) fn ls_command(command: Command) -> Command {
    command
        .about("List a repository's pull requests and their previews")
        .arg(repo_arg())
        .arg(project_arg())
}

pub(super) fn deploy_command(command: Command) -> Command {
    command
        .about("Deploy a pull request's latest commit as a preview")
        .long_about(
            "Deploy a pull request's latest commit as a preview: a copy of the Environment \
             previews start from, with empty databases, on one of the Servers previews run on. \
             It deploys in every Project that previews the repository. Each later push to a \
             member's pull request redeploys it.",
        )
        .arg(number_arg())
        .arg(repo_arg())
        .arg(project_arg())
}

pub(super) fn close_command(command: Command) -> Command {
    command
        .about("Close a pull request's preview and delete its data")
        .long_about(
            "Take a pull request's preview off its Server and delete its copy and databases. \
             The pull request stays open and can deploy again, with empty databases.",
        )
        .arg(number_arg())
        .arg(repo_arg())
        .arg(project_arg())
        .arg(yes("Delete the preview's data without asking"))
}

pub(super) fn on_command(command: Command) -> Command {
    command
        .about("Turn previews on, or change what they copy and where they run")
        .long_about(
            "Sign the repository's preview rule with this device's key. Members' pull requests \
             may then deploy as previews: copies of the start-from Environment, with its \
             secrets, on the Servers you pick. Your Servers check the signature themselves.",
        )
        .arg(repo_arg())
        .arg(project_arg())
        .arg(
            value("from", None)
                .value_name("ENV")
                .help("The Environment previews copy [default: the one they copy now]"),
        )
        .arg(servers_arg())
        .arg(limit_arg())
        .arg(yes("Sign without asking"))
}

pub(super) fn off_command(command: Command) -> Command {
    command
        .about("Turn previews off: every preview closes and its data is deleted")
        .long_about(
            "Sign the last generation of the repository's preview rule with this device's key. \
             Your Servers refuse to start a preview under it again, and the pull requests stay \
             open.",
        )
        .arg(repo_arg())
        .arg(project_arg())
        .arg(yes("Turn previews off without asking"))
}
