import type { StagingAgent } from "@ployz/sdk";
import type { Caller } from "#/modules/identity/actor";

const AGENT_NAMES = new Map([
  ["claude-code", "Claude Code"],
  ["cursor", "Cursor"],
  ["codex", "Codex"],
  ["gemini-cli", "Gemini CLI"],
  ["opencode", "opencode"],
  ["amp", "Amp"],
  ["mcp", "MCP client"],
]);

export const agentName = (detected: string) => AGENT_NAMES.get(detected) ?? detected;

export const stagingAgent = (caller: Pick<Caller, "credential" | "via" | "agent">): StagingAgent | undefined => {
  if (caller.via === "dashboard") return undefined;
  if (caller.credential.kind === "oauth") return { client: caller.credential.client ?? "Remote MCP", via: "remote_mcp" };
  if (caller.agent !== undefined) return { client: agentName(caller.agent.name), via: caller.agent.mcp ? "local_mcp" : "cli" };
  if (caller.credential.kind === "token") return caller.credential.made === "agent" ? { client: "Agent", via: "cli" } : { client: "CI", via: "ci" };
  return caller.via === "agent" ? { client: "Ployz agent", via: "dashboard" } : undefined;
};
