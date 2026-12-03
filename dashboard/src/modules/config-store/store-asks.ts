import type { Asks, ConfigCommand } from "@ployz/sdk";
import type { Caller } from "#/modules/identity/actor";

const agentShips = (via: Caller["via"], command: ConfigCommand) =>
  via === "agent" && command.command === "admit" && (command.admit === "deploy" || command.admit === "retry" || command.admit === "latest");

/** Which Deploys need a yes: every Deploy or retry an agent asks for, else only a Deploy that destroys something. */
export function approvalAsks(via: Caller["via"], command: ConfigCommand): Asks {
  return agentShips(via, command) ? "every_deploy" : "destroys";
}
