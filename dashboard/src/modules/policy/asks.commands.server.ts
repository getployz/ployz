import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { defineCommand } from "#/modules/commands/define";
import { organizationAsksOf, setOrganizationAsks } from "#/modules/policy/asks.server";
import type { OrganizationAsks } from "#/modules/policy/decide";

const AskOrAllow = Schema.Literals(["ask", "allow"]);
const setting = (description: string) => Schema.optionalKey(AskOrAllow.annotate({ description: `${description}: ask or allow. Leave it out to keep it as it is` }));

const Asks = Schema.Struct({ agent_deploys: AskOrAllow, destructive_deploys: AskOrAllow, server_removals: AskOrAllow });

const shown = (asks: OrganizationAsks): typeof Asks.Type =>
  ({ agent_deploys: asks.agentDeploys, destructive_deploys: asks.destructiveDeploys, server_removals: asks.serverRemovals });

export const orgAsks = defineCommand({
  name: "org_asks",
  requires: "environments:approvals",
  path: ["org", "asks"],
  about: "Show or change what an agent asks a person first across the Organization. An Environment's own setting, from ployz env asks, comes before these",
  title: "Change Organization approvals",
  examples: ["ployz org asks", "ployz org asks --agent-deploys allow", "ployz org asks --server-removals ask"],
  kind: "write",
  removes: false,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({
    agent_deploys: setting("Whether every deploy an agent makes asks a person first"),
    destructive_deploys: setting("Whether an agent's deploy that removes a Service or deletes Volume data asks a person first"),
    server_removals: setting("Whether an agent's Server removal asks a person first"),
  }),
  output: Asks,
  render: "record",
  run: (caller, input) => Effect.gen(function* () {
    const change: Partial<{ -readonly [K in keyof OrganizationAsks]: OrganizationAsks[K] }> = {};
    if (input.agent_deploys !== undefined) change.agentDeploys = input.agent_deploys;
    if (input.destructive_deploys !== undefined) change.destructiveDeploys = input.destructive_deploys;
    if (input.server_removals !== undefined) change.serverRemovals = input.server_removals;
    const asks = Object.keys(change).length === 0 ? yield* organizationAsksOf(caller.organization.id) : yield* setOrganizationAsks(caller, change);
    return { ok: true, output: shown(asks) } as const;
  }),
});
