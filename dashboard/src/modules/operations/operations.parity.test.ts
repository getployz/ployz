import { readdirSync, readFileSync } from "node:fs";
import { Schema } from "effect";
import { describe, expect, it } from "vitest";
import { OPERATIONS, REQUEST_SCOPES } from "#/modules/operations/operations";
import { OPERATION_PARITY } from "#/modules/operations/operations.parity";

const AGENT_TOOLS = new URL("../../../../core/crates/ployz-agent-tools/tests/snapshots/agent_tools.json", import.meta.url);
const SRC = new URL("../../", import.meta.url);

const CONFIG_STORE_TOOLS = new Set(["volume_add", "volume_update", "volume_remove"]);
/** Fields that address or key a call rather than carry an option. */
const ADDRESSING = {
  agent: new Set(["request_key", "approve"]),
  // `server_name` is the name the CLI showed for the Server, which its run row keeps: a label, like `stops`.
  // `approval` is the Device's signed VolumeApproval the Machines check, like the dialog's `approvalId`, and
  // `service` the start spec a Move's approval signs.
  cli: new Set(["kind", "server_name", "approval", "service"]),
  ui: new Set(["organizationSlug", "requestId", "approvalId", "approval"]),
} as const;

const THROUGH_COMMANDS = new Set(["release_channel", "automatic_upgrades"]);

const AgentTools = Schema.fromJsonString(Schema.Struct({
  tools: Schema.Array(Schema.Struct({
    name: Schema.String,
    read_only: Schema.Boolean,
    gate: Schema.Literals(["never", "store", "cloud"]),
    input_schema: Schema.Struct({ properties: Schema.optional(Schema.Record(Schema.String, Schema.Struct({}))) }),
  })),
}));
const { tools: agentTools } = Schema.decodeUnknownSync(AgentTools)(readFileSync(AGENT_TOOLS, "utf8"));
/** The CLI route tables: each module's `*.cli.server.ts`, and the GitHub routes the CLI route folder owns. */
const cliRoutes = readdirSync(SRC, { recursive: true, encoding: "utf8" })
  .filter((path) => path.endsWith(".cli.server.ts") || path.endsWith("-github.cli.ts"))
  .map((path) => readFileSync(new URL(path, SRC), "utf8"))
  .join("\n");

type Surface = "cli" | "agent" | "ui";
type Carried = { readonly via: string | readonly string[] } | { readonly omitted: string };
type Present = { readonly options: Readonly<Record<string, Carried>> };

const vias = (carried: Carried) => ("via" in carried ? [carried.via].flat() : []);

/** The fields one surface of one operation has, or why it has none. */
function fieldsOf(surface: Surface, present: Present) {
  if (surface === "agent") {
    const { tool } = present as Present & { readonly tool: string };
    const found = agentTools.find(({ name }) => name === tool);
    return { fields: Object.keys(found?.input_schema.properties ?? {}), where: `agent tool ${tool}` };
  }
  if (surface === "cli") {
    const { route, body } = present as Present & { readonly route: string; readonly body: { readonly fields: object } | null };
    const params = route.split(/[ /]/).filter((segment) => segment.startsWith(":"));
    return { fields: [...params, ...Object.keys(body?.fields ?? {})], where: `CLI ${route}` };
  }
  const { fn, input } = present as Present & { readonly fn: string; readonly input: { readonly fields: object } };
  return { fields: Object.keys(input.fields), where: `${fn}'s input` };
}

/** Every way a surface disagrees with the registry, one line each naming the operation, surface and option. */
function drift(): string[] {
  const problems: string[] = [];
  const agentClaims = new Map<string, Set<string>>();
  for (const [operation, definition] of Object.entries(OPERATION_PARITY)) {
    const options = Object.keys(definition.options.fields);
    for (const surface of ["cli", "agent", "ui"] as const) {
      const declared = definition.surfaces[surface];
      if ("absent" in declared) continue;
      const present = declared as Present;
      const { fields, where } = fieldsOf(surface, present);
      const claimed = new Set<string>();
      for (const option of options) {
        const carried = present.options[option];
        if (carried === undefined) {
          problems.push(`${operation} ${surface} ${option}: no mapping; carry it with via or declare it omitted`);
          continue;
        }
        for (const field of vias(carried)) {
          claimed.add(field);
          if (!fields.includes(field)) problems.push(`${operation} ${surface} ${option}: via "${field}" is not a field of ${where}`);
        }
      }
      if (surface === "agent") {
        const { tool, selects } = present as Present & { readonly tool: string; readonly selects?: string };
        const tools = agentClaims.get(tool) ?? new Set();
        for (const field of claimed) tools.add(field);
        if (selects !== undefined) {
          tools.add(selects);
          if (!fields.includes(selects)) problems.push(`${operation} agent: selects "${selects}", which is not a field of ${where}`);
        }
        agentClaims.set(tool, tools);
        const found = agentTools.find(({ name }) => name === tool);
        if (found === undefined) problems.push(`${operation} agent: tool ${tool} is not in agent_tools.json`);
        else if (found.read_only) problems.push(`${operation} agent: tool ${tool} is read-only`);
        continue;
      }
      if (surface === "cli") {
        const { route } = present as Present & { readonly route: string };
        if (!cliRoutes.includes(`"${route}":`)) problems.push(`${operation} cli: no CLI route table has "${route}"`);
      }
      for (const field of fields) {
        const picksOperation = surface === "ui" && where === "actServiceServerFn's input" && field === "verb";
        if (!claimed.has(field) && !ADDRESSING[surface].has(field) && !picksOperation) {
          problems.push(`${operation} ${surface}: ${where} has "${field}", which carries no option`);
        }
      }
    }
  }
  const idempotent = new Set<unknown>(Object.values(OPERATIONS).map(({ idempotency }) => idempotency));
  for (const tool of REQUEST_SCOPES) {
    if (!idempotent.has(tool)) problems.push(`request scope ${tool}: no operation is idempotent under it`);
  }
  const scopes = new Set<string>(REQUEST_SCOPES);
  const runsInCloud = ({ name, gate }: (typeof agentTools)[number]) =>
    scopes.has(name) || gate === "cloud" || /^(server|volume)_/.test(name);
  for (const tool of agentTools) {
    if (tool.read_only || CONFIG_STORE_TOOLS.has(tool.name) || !runsInCloud(tool)) continue;
    const claimed = agentClaims.get(tool.name);
    if (claimed === undefined) {
      problems.push(`agent tool ${tool.name}: no operation carries it`);
      continue;
    }
    for (const field of Object.keys(tool.input_schema.properties ?? {})) {
      if (!claimed.has(field) && !ADDRESSING.agent.has(field) && !THROUGH_COMMANDS.has(field)) {
        problems.push(`agent tool ${tool.name}: "${field}" carries no option of any operation`);
      }
    }
  }
  return problems;
}

const ROUTE = /^\s*"((?:GET|POST|PUT|PATCH|DELETE) [^"]+)":/gm;
const cliHandlers = new Map([...cliRoutes.matchAll(ROUTE)].map((found, index, all) =>
  [found[1] ?? "", cliRoutes.slice(found.index, all[index + 1]?.index ?? cliRoutes.length)] as const));

function unkeyed(): string[] {
  const problems: string[] = [];
  const scopes = new Set<unknown>(REQUEST_SCOPES);
  const keyed = new Set(Object.entries(OPERATIONS).flatMap(([name, { idempotency }]) => (scopes.has(idempotency) ? [name] : [])));
  for (const [operation, definition] of Object.entries(OPERATION_PARITY)) {
    if (!keyed.has(operation)) continue;
    const { agent, cli, ui } = definition.surfaces;
    const reasons: Readonly<Record<string, string>> = "route" in cli ? cli.unkeyed ?? {} : {};
    const named = [...cliHandlers].filter(([, handler]) => handler.includes(`OPERATIONS["${operation}"]`)).map(([route]) => route);
    for (const route of new Set([...("route" in cli ? [cli.route] : []), ...named])) {
      if (cliHandlers.get(route)?.includes("keyedCall(") !== true && reasons[route] === undefined) {
        problems.push(`${operation} cli: ${route} reads no request key; read it with keyedCall or say why it is unkeyed`);
      }
    }
    if ("tool" in agent && !CONFIG_STORE_TOOLS.has(agent.tool) && !fieldsOf("agent", agent).fields.includes("request_key")) {
      problems.push(`${operation} agent: tool ${agent.tool} carries no request_key`);
    }
    if ("fn" in ui && !("unkeyed" in ui) && !fieldsOf("ui", ui).fields.includes("requestId")) {
      problems.push(`${operation} ui: ${ui.fn}'s input carries no requestId; mint one per action or say why it is unkeyed`);
    }
  }
  return problems;
}

describe("operation parity", () => {
  it("carries every option of every operation on each surface, or says why not, and leaves no surface field unclaimed", () => {
    expect(drift()).toEqual([]);
  });

  it("carries a request key the caller mints once on every surface of an operation held under a request scope", () => {
    expect(unkeyed()).toEqual([]);
  });
});
