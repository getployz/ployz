import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { asRecord, projectJsonValue } from "#/lib/json";
import { decodeInput, NAMESPACE, type Outcome, refuse, remoteTool, settle } from "#/modules/agent/remote-tool.server";
import type { AgentCaller } from "#/modules/identity/actor";
import { controlServiceForAgent, type ServiceAction } from "#/modules/live-cluster/service-control.server";
import type { JsonObject } from "#/db/tables";

const ControlInput = Schema.Struct({ namespace: Schema.String, service: Schema.NonEmptyString });

const inputSchema: JsonObject = {
  type: "object",
  additionalProperties: false,
  properties: { namespace: NAMESPACE, service: { type: "string", description: "The Service's name, as service_ls lists it." } },
  required: ["namespace", "service"],
};

const runControl = (action: ServiceAction) => Effect.fn("ControlTools.run")(function* (caller: AgentCaller, raw: JsonObject) {
  const { namespace, service } = yield* decodeInput(ControlInput, raw);
  const result = yield* controlServiceForAgent(caller, { namespace, service, action });
  const said = asRecord(projectJsonValue({ namespace, service, action, ...result })) ?? {};
  if (!result.finished) {
    return { ok: true, value: { ...said, message: `Your servers are still working on it, and finish without this call. Don't send it again; service_ls shows how ${service} runs.` } } satisfies Outcome;
  }
  if (result.failed.length === 0) return { ok: true, value: said } satisfies Outcome;
  return refuse("conflict", result.failed.map(({ server, reason }) => `${server}: ${reason}`).join("; "), said);
});

const ANSWER = "Answers with the servers where it's done, and any that didn't answer, where nothing changed. If the call is cut off, the work may be unfinished: check with service_ls.";

/**
 * The tools Remote MCP changes what runs with. Each takes only a Service's name, so an agent can't pick an image, a
 * setting, a count or a server through one.
 */
export const CONTROL_TOOLS = [
  remoteTool({
    name: "service_restart",
    title: "Restart a Service",
    description: `Stop and start a Service's copies, one at a time, with the same image and settings. With one copy the Service is down until it's back. It doesn't pick up drafts. ${ANSWER}`,
    inputSchema,
    readOnly: false,
    destructive: true,
    run: (caller, input) => settle(runControl("restart")(caller, input)),
  }),
  remoteTool({
    name: "service_stop",
    title: "Stop a Service",
    description: `Stop every copy of a Service. Its domains stop working until it's started or deployed, so ask the person first unless they asked for it. Its containers and data stay. ${ANSWER}`,
    inputSchema,
    readOnly: false,
    destructive: true,
    idempotent: true,
    run: (caller, input) => settle(runControl("stop")(caller, input)),
  }),
  remoteTool({
    name: "service_start",
    title: "Start a Service",
    description: `Start a stopped Service's copies again, with the same image and settings, and wait for their healthchecks. ${ANSWER}`,
    inputSchema,
    readOnly: false,
    idempotent: true,
    run: (caller, input) => settle(runControl("start")(caller, input)),
  }),
];
