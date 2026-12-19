//! `ployz domain`: a Service's public domains in the Config Store. A generated one
//! lives under the Organization's Cluster Domain; a custom one is any hostname you own.
//! Both are staged until a Deploy, and each reads Ready, Setting up or Needs attention
//! with at most one action.

use clap::Command;

use super::place;
use crate::cli::{positional, repeated, value};

pub(super) fn group(command: Command) -> Command {
    command.about("Manage public domains")
}

pub(super) fn add_command(command: Command) -> Command {
    place::scoped(
        command.about("Give a Service a domain: HOST for a custom one, none for a generated one"),
    )
    .arg(positional("service", true).help("Service name"))
    .arg(positional("host", false).help("Custom hostname, like app.example.com"))
    .arg(value("prefix", None).conflicts_with("host").help(
        "Generated domain's prefix [default: a free one when the Service has no generated domain]",
    ))
    .arg(
        value("port", None)
            .value_parser(clap::value_parser!(u16).range(1..))
            .help("Container port it reaches [default: the container's PORT]"),
    )
    .args(login_args())
}

pub(super) fn set_command(command: Command) -> Command {
    place::scoped(command.about(
        "Change a Service's domain: a generated one's prefix, its port or its Ployz login; staged until you deploy",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("prefix", true).help(
        "The domain to change, or a new prefix for its generated domain: one DNS label, unique among the Organization's generated domains",
    ))
    .arg(
        value("domain", None)
            .help("Which generated domain, by hostname or prefix, when it has several"),
    )
    .arg(
        value("port", None)
            .value_parser(clap::value_parser!(u16).range(1..))
            .help("Container port it reaches [default: the container's PORT]"),
    )
    .args(login_args())
    .arg(
        value("patch", None)
            .value_name("JSON")
            .conflicts_with_all(["login", "login-open", "login-only", "login-user-header"])
            .help("Set the domain's login from an object shaped like its --json, for example '{\"login\":{\"open\":[\"/webhook/*\"]}}'; null removes it"),
    )
}

fn login_args() -> [clap::Arg; 4] {
    [
        value("login", None)
            .num_args(0..=1)
            .require_equals(true)
            .default_missing_value("on")
            .value_parser(["on", "off"])
            .help("Ask visitors to sign in with Ployz first; =off lets everyone in again"),
        repeated("login-open")
            .value_name("PATH")
            .conflicts_with("login-only")
            .help("A path anyone reaches without signing in, like /webhook/*; repeat for more"),
        repeated("login-only")
            .value_name("PATH")
            .help("Ask for the login only on this path, like /admin/*; repeat for more"),
        value("login-user-header", None)
            .value_name("HEADER")
            .help("Send who signed in to the app in this header too, like X-WEBAUTH-USER"),
    ]
}

pub(super) fn list_command(command: Command) -> Command {
    place::scoped(
        command.about("List domains: Ready, Setting up or Needs attention, and what to do"),
    )
    .arg(positional("service", false).help("Only this Service's domains"))
}

pub(super) fn remove_command(command: Command) -> Command {
    place::scoped(command.about("Remove a domain; it serves until a Deploy"))
        .arg(positional("domain", true).help("Hostname, or a generated domain's prefix"))
}

pub(super) fn check_command(command: Command) -> Command {
    place::scoped(command.about("Re-check a domain's DNS and certificate now"))
        .arg(positional("domain", true).help("Hostname, or a generated domain's prefix"))
}
