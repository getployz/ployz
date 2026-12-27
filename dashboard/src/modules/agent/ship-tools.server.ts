import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import type { JsonObject } from "#/db/tables";
import { asRecord, projectJsonValue } from "#/lib/json";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { NO_SERVERS_MESSAGE } from "#/modules/agent/call-cloud.server";
import { decodeInput, NAMESPACE, type Outcome, refuse, remoteTool, settle } from "#/modules/agent/remote-tool.server";
import { parseNamespace } from "#/modules/drafts/drafts.server";
import { askForHead, readServiceShip, type ServiceShip, servicesOf } from "#/modules/driver/branch-ship.server";
import type { ServiceRef } from "#/modules/driver/tables";
import { findGithubRepositoryByIdForOrganization } from "#/modules/github/github.repository";
import type { AgentCaller, Caller } from "#/modules/identity/actor";
import { requireAccessById } from "#/modules/organization/access.server";
import { landsIn } from "#/modules/policy/decide";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";

const ShipInput = Schema.Struct({ namespace: Schema.String, service: Schema.NonEmptyString });

const inputSchema: JsonObject = {
  type: "object",
  additionalProperties: false,
  properties: { namespace: NAMESPACE, service: { type: "string", description: "The Service's name, as service_ls lists it." } },
  required: ["namespace", "service"],
};

const STATUS_TOOL = "service_ship_status";

const said = ({ state, commit, reason }: Pick<ServiceShip, "state" | "commit" | "reason">) => {
  switch (state) {
    case "waiting": return `It waits for its turn, then ships the newest commit the branch has at that moment. Read ${STATUS_TOOL} again in a minute.`;
    case "building": return `Commit ${commit} is building or deploying. Read ${STATUS_TOOL} again in a minute.`;
    case "live": return [`Commit ${commit} went live.`, reason, "Something deployed since may have replaced it: service_ls shows what runs now."].filter((line) => line !== null).join(" ");
    case "unchanged": return `Nothing to do: the servers already ran commit ${commit}, the branch's newest.`;
    case "failed": return reason ?? "It didn't go live.";
    case "unknown": return reason ?? "Ployz Cloud doesn't know how this ended.";
  }
};

const shipAnswer = Effect.fn("ShipTools.answer")(function* (organizationId: string, asked: ServiceRef) {
  const ship = yield* readServiceShip(organizationId, asked);
  if (ship === null) {
    return { ok: true, value: { ...asked, state: "unknown", message: "Ployz Cloud has no record of shipping this Service from a branch. service_ship ships its newest commit, once a person has approved that." } } satisfies Outcome;
  }
  const repository = yield* findGithubRepositoryByIdForOrganization(organizationId, ship.repositoryId);
  const last = "last" in ship && ship.last !== null ? { state: ship.last.state, commit: ship.last.commit, at: ship.last.at?.toISOString() ?? null, message: said(ship.last) } : undefined;
  return {
    ok: true,
    value: asRecord(projectJsonValue({
      ...asked, state: ship.state, commit: ship.commit, at: ship.at?.toISOString() ?? null, message: said(ship), repository: repository?.fullName ?? null, branch: ship.branch,
      ...(last !== undefined && { last }),
    })) ?? {},
  } satisfies Outcome;
});

const needsApproval = ({ namespace, service }: ServiceRef) => refuse(
  "approval_required",
  `Nobody has approved shipping ${service} in ${namespace} from a branch, so nothing was asked for. A person has to approve an automatic deploy rule for it with their own key first.`,
);

const openPushRules = Effect.fn("ShipTools.rules")(function* (organizationId: string) {
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status === "no_connection") return refuse("conflict", NO_SERVERS_MESSAGE);
  if (opened.status !== "connected") return refuse("unavailable", SERVERS_UNANSWERED_MESSAGE);
  return yield* opened.connected.pushRules().pipe(Effect.catch(() => Effect.succeed(refuse("unavailable", SERVERS_UNANSWERED_MESSAGE))));
}, Effect.scoped);

/** Ask for the newest commit of the branch that ships `asked`, or say why nothing was asked for. */
export const shipNewest = Effect.fn("ShipTools.ask")(function* (caller: Caller, asked: ServiceRef) {
  const organizationId = caller.organization.id;
  yield* requireAccessById(caller, organizationId, "changes:deploy", landsIn(asked.namespace));
  const rules = yield* openPushRules(organizationId);
  if ("ok" in rules) return rules;
  const [covering, ...others] = rules.filter((rule) => rule.namespace === asked.namespace && rule.services.includes(asked.service));
  if (covering === undefined) return needsApproval(asked);
  const { source } = covering;
  const isSource = (rule: typeof covering) => rule.source.repository_id === source.repository_id && rule.source.branch === source.branch;
  if (!others.every(isSource)) {
    return refuse("conflict", `More than one branch ships ${asked.service}: ${[covering, ...others].map((rule) => rule.source.branch).join(", ")}. A person turns off the rules it doesn't need. Nothing was asked for.`);
  }
  const shipping = rules.filter(isSource);
  const everyEnvironmentShippedTo = new Set(shipping.map((rule) => rule.namespace));
  for (const namespace of everyEnvironmentShippedTo) {
    yield* requireAccessById(caller, organizationId, "changes:deploy", landsIn(namespace));
  }
  yield* askForHead(organizationId, { repositoryId: source.repository_id, branch: source.branch }, servicesOf(shipping));
  return null;
});

const runShip = Effect.fn("ShipTools.ship")(function* (caller: AgentCaller, raw: JsonObject) {
  const input = yield* decodeInput(ShipInput, raw);
  const asked = { namespace: yield* parseNamespace(input.namespace), service: input.service };
  return (yield* shipNewest(caller, asked)) ?? (yield* shipAnswer(caller.organization.id, asked));
});

const runStatus = Effect.fn("ShipTools.status")(function* (caller: AgentCaller, raw: JsonObject) {
  const input = yield* decodeInput(ShipInput, raw);
  const namespace = yield* parseNamespace(input.namespace);
  yield* requireAccessById(caller, caller.organization.id, "servers:read", landsIn(namespace));
  return yield* shipAnswer(caller.organization.id, { namespace, service: input.service });
});

/**
 * The tools Remote MCP ships new code with. An agent names a Service, never a commit: what ships is the newest commit of
 * the branch in a rule a person signed, and the Servers check that rule again.
 */
export const SHIP_TOOLS = [
  remoteTool({
    name: "service_ship",
    title: "Ship a Service's newest code",
    description: `Build and deploy the newest commit of a Service's branch, once a person has approved automatic deploys from that branch. Other Services approved from the same branch ship with it. Asking again while it waits changes nothing. Read ${STATUS_TOOL} to hear how it went.`,
    inputSchema,
    readOnly: false,
    run: (caller, input) => settle(runShip(caller, input)),
  }),
  remoteTool({
    name: STATUS_TOOL,
    title: "See how shipping a Service went",
    description: "How the last push or service_ship of a Service's branch went. `state` is waiting, building, live, unchanged (the newest commit already ran), failed, or unknown when Ployz Cloud can't tell. `message` says why, and what to do.",
    inputSchema,
    readOnly: true,
    run: (caller, input) => settle(runStatus(caller, input)),
  }),
];
