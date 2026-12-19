use super::super::place;
use clap::Command;

use crate::cli::{base, positional, value};

pub(in crate::handlers) fn move_command(command: Command) -> Command {
    place::scoped(base(
        command,
        "Move one copy of a Service to another Server: the new copy serves before the old one stops",
    ))
    .long_about("Start one copy of a replicated Service on --to from the image its copy runs, switch traffic to it, then stop the old copy. --from names the Server to take the copy from, and is needed only when the Service runs on more than one. Nothing is pinned: the next deploy spreads copies as it always does, and may move this one again. Ctrl-C removes the new copy only until the move asks its Server to put it In; after that both copies can be left In, and running the move again finishes it. A Service that mounts a volume moves with its volume: mirror the volume onto --to first with ployz volume mirror.")
    .arg(positional("service", true).help("Service name"))
    .arg(value("to", None).required(true).help("Server to move the copy to"))
    .arg(value("from", None).help("Server to take the copy from, when the Service runs on several"))
    .arg(value("max-downtime", None).help("For a Service with a volume: the longest it may be down, like 60s (20s by default)"))
    .arg(
        clap::Arg::new("no-keep-mirror")
            .long("no-keep-mirror")
            .action(clap::ArgAction::SetTrue)
            .help("For a Service with a volume: don't keep a mirror of it on the old Server"),
    )
}
