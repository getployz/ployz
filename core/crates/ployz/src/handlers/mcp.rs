//! `ployz mcp`: the agent tools over stdio.

use clap::Command;

pub(super) fn command(command: Command) -> Command {
    command.about("Serve the agent tools to a coding agent as MCP tools over stdio")
}
