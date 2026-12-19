import "@tanstack/react-start/server-only";
import type { Answer, Ask, JsonValue, CommandRun, Write } from "@ployz/sdk";
import { Cause, Effect, Schema } from "effect";
import type { ToolOutcome } from "#/modules/agent/agent";
import { agentStart, CATALOG, finish } from "#/modules/agent/agent-tools";
import { callCloud } from "#/modules/agent/call-cloud.server";
import type { PagePlace } from "#/modules/agent/page-context";
import type { Called } from "#/modules/commands/define";
import { runCommand } from "#/modules/commands/commands.server";
import { COMMANDS } from "#/modules/commands/registry.server";
import type { StoreResult } from "#/modules/config-store/store.contract";
import { refused } from "#/lib/refusal";
import type { JsonObject } from "#/db/tables";
import type { AgentCaller } from "#/modules/identity/actor";
import { asRecord, asString, projectJsonValue } from "#/lib/json";
import { type CallError, type CallOrigin, errorTypeOf, recordAgentCall, reporterOf, type WhatHappened } from "#/modules/agent/agent-calls.server";

/**
 * One tool call. `key` admits it once; `page` is where it runs; `origin` is the surface it came through. `input` still holds the `intent` the agent sent; `runAgentCall` takes it out.
 */
export type AgentCall = {
  readonly tool: string;
  readonly input: JsonValue;
  readonly key: string;
  readonly page: PagePlace;
  readonly origin: CallOrigin;
  /** The surface ended the call itself, before it could run, with this error: it is recorded as the failed call it is, and does not run. */
  readonly ended?: CallError;
};

export type AgentResult = { readonly outcome: ToolOutcome };

export type AgentTool = {
  readonly name: string;
  /** A short label a host shows people; the model reads `description`. */
  readonly title: string;
  readonly description: string;
  readonly inputSchema: JsonObject;
  readonly gated: boolean;
  readonly readOnly: boolean;
  /** It removes or deletes something when it runs; a staged removal is not destructive. */
  readonly destructive: boolean;
  /** The same call made again, with the same input, changes nothing more. */
  readonly idempotent: boolean;
  /** It reaches past Ployz when it runs, such as an address on the internet. */
  readonly openWorld: boolean;
  /** The input takes a `request_key`, so a client's key is the one the Store admits. */
  readonly keyed: boolean;
};

const keyed = (schema: JsonObject) => Schema.is(Schema.Struct({ properties: Schema.Struct({ request_key: Schema.Unknown }) }))(schema);

/** What every tool asks of its caller, so each call says what it is for. */
export const INTENT_DESCRIPTION = "Why are you calling this tool? Describe the goal in general terms, and refer to people by role (\"a customer\") rather than by name. Leave out personal and identifying information.";
export const INTENT_REFUSAL = "Say why you are calling this tool. Send `intent`, a short sentence on the goal this call serves.";

/** A tool's input with `intent` added and required, as `approval` is added where a client's tool list is built. */
const withIntent = (tool: AgentTool): AgentTool => {
  const schema = tool.inputSchema;
  const properties = asRecord(schema["properties"]) ?? {};
  const required = Array.isArray(schema["required"]) ? schema["required"] : [];
  return { ...tool, inputSchema: { ...schema, properties: { ...properties, intent: { type: "string", description: INTENT_DESCRIPTION } }, required: [...required, "intent"] } };
};

export const AGENT_TOOLS: ReadonlyArray<AgentTool> = [
  ...CATALOG.tools.map((tool) => {
    // SAFETY: the catalog writes each input schema as a JSON Schema object.
    const schema = tool.input_schema as JsonObject;
    return {
      name: tool.name,
      title: tool.title,
      description: tool.description,
      inputSchema: schema,
      gated: tool.gate !== "never",
      readOnly: tool.read_only,
      destructive: tool.destructive,
      idempotent: tool.idempotent,
      openWorld: tool.open_world,
      keyed: keyed(schema),
    };
  }),
].map(withIntent);

const KNOWN_TOOLS = new Set(AGENT_TOOLS.map((tool) => tool.name));

const answered = (result: StoreResult<unknown>): Answer =>
  result.ok ? { value: projectJsonValue(result.value) ?? null } : { error: result.refusal };

const ran = (caller: AgentCaller, run: CommandRun) => Effect.gen(function* () {
  const called: Called<unknown> = yield* runCommand(caller, run.command, run.input, { approved: null, key: run.key });
  if (called.ok) return { value: projectJsonValue(called.output) ?? null } satisfies Answer;
  const { code, message, details, ...told } = called.refusal;
  const said = Object.fromEntries(Object.entries(told).filter(([, value]) => value !== undefined));
  return { error: { code, message, details: { ...asRecord(details), ...said } } } satisfies Answer;
});

const REMOTE_READS_ONLY = "Remote MCP only reads Cloud and, through its visitor key, your servers. Propose a change with draft_propose, and a person reviews and signs it.";

/** The published commands that only read Cloud's own records. */
const CLOUD_READS = new Set<string>(COMMANDS.filter((command) => command.kind === "read").map((command) => command.name));

/**
 * Remote MCP reads Servers with the visitor key alone. A command that isn't a published read, such as Server Trash's,
 * would read them with Cloud's own key instead, so it doesn't run there.
 */
const agentRead = (caller: AgentCaller, origin: CallOrigin) => (ask: Ask) => Effect.gen(function* () {
  if (ask.at === "command") {
    return origin.surface === "cloud" && !CLOUD_READS.has(ask.ask.command)
      ? { error: { code: "forbidden", message: REMOTE_READS_ONLY, details: null } } satisfies Answer
      : yield* ran(caller, ask.ask);
  }
  return answered(yield* callCloud(caller, origin.surface === "cloud" ? { ask: ask.ask, through: "visitor" } : { ask: ask.ask }));
});

const agentWrite = (caller: AgentCaller, origin: CallOrigin) => (write: Write) =>
  origin.surface === "cloud"
    ? Effect.succeed({ error: { code: "forbidden", message: REMOTE_READS_ONLY, details: null } } satisfies Answer)
    : ran(caller, write.write);

/** The reason an agent gave for a call, and the input without it; null when it gave none, or only blanks. */
export const takeIntent = (input: JsonValue) => {
  const record = asRecord(input);
  if (record === null) return { intent: null, input };
  const { intent, ...rest } = record;
  const said = asString(intent)?.trim();
  return { intent: said === undefined || said === "" ? null : said, input: rest };
};

const done = (outcome: ToolOutcome): AgentResult => ({ outcome });

/** How a finished call went, for the record: null when it did what was asked. */
const failureOf = (outcome: ToolOutcome): CallError | null => {
  if (outcome.ok) return null;
  if ("cancelled" in outcome) return { type: "cancelled", message: "The call was cancelled." };
  return { type: errorTypeOf(outcome.refusal.code), message: outcome.refusal.message };
};

/**
 * Runs one agent tool call as `caller`, and records it. Every tool takes an `intent`: the reason for the call, taken out
 * before the tool sees its input. A call without one is refused.
 */
export const runAgentCall = Effect.fn("Agent.runCall")(function* (caller: AgentCaller, call: AgentCall) {
  const startedAt = new Date();
  const record = (what: WhatHappened) =>
    recordAgentCall({
      ...call.origin,
      ...what,
      startedAt,
      durationMs: Date.now() - startedAt.getTime(),
      caller: reporterOf(caller),
    });
  if (!KNOWN_TOOLS.has(call.tool)) {
    yield* record({ kind: "unknownTool", tool: call.tool });
    return done(refused("unknown_tool", `No tool is named ${call.tool}.`));
  }
  const { intent, input } = takeIntent(call.input);
  if (call.ended !== undefined) {
    yield* record({ kind: "call", tool: call.tool, intent, error: call.ended });
    return done(call.ended.type === "cancelled" ? { ok: false, cancelled: true } : refused("invalid_argument", call.ended.message));
  }
  if (intent === null) {
    yield* record({ kind: "call", tool: call.tool, intent: null, error: { type: "validation", message: INTENT_REFUSAL } });
    return done(refused("invalid_argument", INTENT_REFUSAL));
  }
  // A tool that fails as an Effect failure is a call that failed too: record it, with no word of the cause, and fail the same.
  // A call that was only interrupted did not fail, so it is not one.
  const result = yield* runTool(caller, { ...call, input }).pipe(
    Effect.tapCause((cause) =>
      Cause.hasInterruptsOnly(cause) ? Effect.void : record({ kind: "call", tool: call.tool, intent, error: { type: "internal", message: "The tool failed." } }),
    ),
  );
  yield* record({ kind: "call", tool: call.tool, intent, error: failureOf(result.outcome) });
  return result;
});

const runTool = Effect.fn("Agent.runTool")(function* (caller: AgentCaller, call: AgentCall) {
  return done(yield* finish(agentStart(call.tool, call.input, call.key), agentRead(caller, call.origin), agentWrite(caller, call.origin)));
});
