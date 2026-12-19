import "@tanstack/react-start/server-only";
import type { ResolvedServiceSpec } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { asRecord, projectJsonValue } from "#/lib/json";
import { callCloud, NO_VISITOR_KEY } from "#/modules/agent/call-cloud.server";
import { decodeInput, NAMESPACE, type Outcome, refuse, remoteTool, settle } from "#/modules/agent/remote-tool.server";
import { isVisitorSession, openVisitorSession } from "#/modules/agent/visitor-key.server";
import { parseNamespace } from "#/modules/drafts/drafts.server";
import type { AgentCaller } from "#/modules/identity/actor";
import { requireAccessById } from "#/modules/organization/access.server";
import { landsIn } from "#/modules/policy/decide";
import { sdkFailureMessage } from "#/modules/runtime/ployz.server";

const answered = (result: { readonly ok: true; readonly value: unknown } | { readonly ok: false; readonly refusal: { readonly code: string; readonly message: string } }): Outcome =>
  result.ok
    ? { ok: true, value: asRecord(projectJsonValue(result.value)) ?? {} }
    : refuse(result.refusal.code, result.refusal.message);

const ServicesInput = Schema.Struct({ namespace: Schema.String });
const LogsInput = Schema.Struct({
  namespace: Schema.String,
  service: Schema.NonEmptyString,
  lines: Schema.optional(Schema.Int.check(Schema.isBetween({ minimum: 1, maximum: 1000 }))),
});

/** A Service as an agent reads it: what runs, never a value. Variables are named, Sealed or not, and hold no value. */
const serviceOf = (specs: ReadonlyArray<ResolvedServiceSpec>) => {
  const [spec] = specs;
  if (spec === undefined) return null;
  return {
    service_id: spec.service_id,
    name: spec.name,
    image: spec.container.image,
    command: spec.container.command,
    mode: spec.mode,
    variables: Object.keys(spec.container.environment).sort(),
    copies: specs.length,
    versions: new Set(specs.map((copy) => JSON.stringify(copy))).size,
  };
};

const runServices = Effect.fn("RemoteReads.services")(function* (caller: AgentCaller, raw: Parameters<typeof decodeInput>[1]) {
  const input = yield* decodeInput(ServicesInput, raw);
  const namespace = yield* parseNamespace(input.namespace);
  yield* requireAccessById(caller, caller.organization.id, "servers:read", landsIn(namespace));
  const opened = yield* openVisitorSession(caller.organization.id);
  if (!isVisitorSession(opened)) return refuse("unavailable", opened.reason === "no_key" ? NO_VISITOR_KEY : "This Organization has no servers yet.");
  const installed = yield* opened.installedSpecs(namespace).pipe(Effect.result);
  if (installed._tag === "Failure") return refuse("unavailable", sdkFailureMessage(installed.failure));
  const byService = new Map<string, ResolvedServiceSpec[]>();
  for (const spec of installed.success.specs) byService.set(spec.service_id, [...byService.get(spec.service_id) ?? [], spec]);
  const services = [...byService.values()].flatMap((specs) => serviceOf(specs) ?? []);
  return { ok: true, value: asRecord(projectJsonValue({ namespace, services, complete: installed.success.complete })) ?? {} } satisfies Outcome;
}, Effect.scoped);

/**
 * The tools Remote MCP reads the Cluster with. Each reads through the Organization's visitor key, which every Server
 * refuses any change, and answers without one by saying how a person adds it.
 */
export const READ_TOOLS = [
  remoteTool({
    name: "server_ls",
    title: "List servers",
    description: "The Organization's servers: name, region, membership and daemon version, as they answer now.",
    inputSchema: { type: "object", additionalProperties: false, properties: {} },
    readOnly: true,
    run: (caller) => settle(callCloud(caller, { ask: { query: "servers", only: null }, through: "visitor" }).pipe(Effect.map(answered))),
  }),
  remoteTool({
    name: "service_ls",
    title: "List an Environment's services",
    description: "What each Service in an Environment runs on the servers now: its image, start command, replicas and variable names. Values stay on the servers.",
    inputSchema: { type: "object", additionalProperties: false, properties: { namespace: NAMESPACE }, required: ["namespace"] },
    readOnly: true,
    run: (caller, input) => settle(runServices(caller, input)),
  }),
  remoteTool({
    name: "logs",
    title: "Read a Service's logs",
    description: "A Service's latest log lines from its servers, every variable value scrubbed.",
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: { namespace: NAMESPACE, service: { type: "string" }, lines: { type: "integer", minimum: 1, maximum: 1000 } },
      required: ["namespace", "service"],
    },
    readOnly: true,
    run: (caller, raw) => settle(Effect.gen(function* () {
      const input = yield* decodeInput(LogsInput, raw);
      const namespace = yield* parseNamespace(input.namespace);
      return answered(yield* callCloud(caller, {
        ask: { query: "logs", namespace, service: input.service, deployment: null, server: null, lines: input.lines ?? 100, since: null },
        through: "visitor",
      }));
    })),
  }),
];
