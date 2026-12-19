import "@tanstack/react-start/server-only";
import type { CloudQuery, ServersAnswer } from "@ployz/sdk";
import { Clock, Effect } from "effect";
import { type StoreResult } from "#/modules/config-store/store.contract";
import { refused, SERVERS_UNANSWERED_MESSAGE, StoreRefused } from "#/lib/refusal";
import { githubBranches, githubCommits, githubConnection } from "#/modules/github/github-cli.server";
import { type Caller, callerEnvironment } from "#/modules/identity/actor";
import { requireClaimed } from "#/modules/sandbox/claim-required.server";
import { countOrganizationMachines } from "#/modules/runtime/connections.server";
import { asRecord } from "#/lib/json";
import { readServersBeingAdded } from "#/modules/machines/add-server/setup-failure.server";
import { answerMetrics } from "#/modules/metrics/agent-metrics.server";
import { OBSERVE_NOT_CONFIGURED } from "#/modules/observe-store/clickhouse.server";
import { answerStoredLogs } from "#/modules/runtime/agent-stored-logs.server";
import { isLogHistoryCursor } from "#/modules/runtime/log-history.server";
import { refusedFor } from "#/modules/operations/gate.server";
import type { Permission } from "#/modules/organization/permissions";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { rpcErrorCode, sdkFailureMessage } from "#/modules/runtime/ployz.server";
import { Conflict, NotFound, Validation } from "#/server/public-error";
import { unixSeconds } from "#/lib/time-range";
import { isVisitorSession, openVisitorSession } from "#/modules/agent/visitor-key.server";

/**
 * `through: "visitor"` reads the Servers with the Organization's visitor key alone, as Remote MCP does: it holds no
 * other key, so a Server refuses it every change.
 */
export type CloudCall = { readonly ask: CloudQuery; readonly through?: "visitor" };
export type Through = CloudCall["through"];

const answer = <A>(value: A): StoreResult<A> => ({ ok: true, value });

const CONNECT_SERVERS = { fix: { fix: "connect_servers" } };
const unreachable = () => refused("unavailable", SERVERS_UNANSWERED_MESSAGE, CONNECT_SERVERS);
/** What Cloud says of a read or change only Servers answer. */
const NOT_IN_CLOUD = "Cloud doesn't run this anymore. Use ployz against your Servers.";
export const NO_SERVERS_MESSAGE = "This Organization has no servers yet. Add one from a terminal; staging still works without one.";

const session = (organizationId: string) =>
  Effect.flatMap(OrganizationRuntime, (runtime) => runtime.open(organizationId)).pipe(
    Effect.map((opened) => opened.status === "connected" ? opened.connected : null),
  );

/** Cloud's own answer for an Organization with no Servers: it needs none of them to know. */
const noServers = (): ServersAnswer => {
  const now = unixSeconds(Date.now());
  return { servers: [], seen: { seen_by: null, observed_at: now, read_at: now, age_seconds: 0, from: "cloud_cache", unanswered: [] } };
};

/** Why Cloud reached no Server: the Organization has none yet, or its Servers aren't answering. */
const notConnected = Effect.fn("CallCloud.notConnected")(function* (organizationId: string) {
  return (yield* countOrganizationMachines(organizationId)) === 0
    ? refused("conflict", NO_SERVERS_MESSAGE, CONNECT_SERVERS)
    : unreachable();
});

/** What Remote MCP says when it has no key to read the Servers with. Cloud's history and drafts still answer. */
export const NO_VISITOR_KEY = "Cloud has no visitor key to read your servers with. A person can make one under Settings, Agents, and trust it with ployz key add --visitor. Logs history, metrics and drafts still work.";

const VISITOR_REFUSED = "Cloud's visitor key couldn't read your servers. A person may not have trusted it yet, or its 30 days ran out: they can trust it again under Settings, Agents.";

const visitorAsk = (organizationId: string, query: CloudQuery, readable: ReadonlyArray<string> | null, sealed: ReadonlyArray<string> | null) =>
  Effect.gen(function* () {
    const opened = yield* openVisitorSession(organizationId).pipe(Effect.catch((error) => Effect.succeed({ failed: error } as const)));
    if ("failed" in opened) return refused("unavailable", VISITOR_REFUSED);
    if (!isVisitorSession(opened)) return opened.reason === "no_key" ? refused("unavailable", NO_VISITOR_KEY) : yield* notConnected(organizationId);
    return yield* opened.agentAsk(query, readable, sealed).pipe(
      Effect.map(answer),
      Effect.catch((error) => Effect.succeed(refused(rpcErrorCode(error) ?? "unavailable", `${sdkFailureMessage(error)} ${VISITOR_REFUSED}`))),
    );
  }).pipe(Effect.scoped);

const runtimeAsk = (organizationId: string, query: CloudQuery, readable: ReadonlyArray<string> | null, sealed: ReadonlyArray<string> | null, through: Through) =>
  through === "visitor" ? visitorAsk(organizationId, query, readable, sealed) : Effect.gen(function* () {
    const connected = yield* session(organizationId);
    if (connected === null) return yield* notConnected(organizationId);
    return yield* connected.agentAsk(query, readable, sealed).pipe(
      Effect.map(answer),
      Effect.catch((error) => Effect.succeed(refused(rpcErrorCode(error) ?? "unavailable", sdkFailureMessage(error)))),
    );
  }).pipe(Effect.scoped);

/**
 * The Namespaces `caller` may read with `permission`: null for a caller held to no Environments, who reads all. A caller
 * held to Environments reads none, and is refused any read that names a Namespace or spans the Organization.
 */
const readableNamespaces = (caller: Caller, permission: Permission, namespace: string | null, organizationWide: boolean) => {
  if (callerEnvironment(caller) === undefined) return { readable: null } as const;
  if (namespace !== null || organizationWide) {
    const refused = refusedFor(caller, permission, "organization");
    if (refused !== null) return { refused } as const;
  }
  return { readable: [] } as const;
};

const runtimeRead = Effect.fn("CallCloud.runtimeRead")(function* (
  caller: Caller, query: CloudQuery, permission: Permission, namespace: string | null, through: Through,
  { organizationWide = false, sealed = null }: { readonly organizationWide?: boolean; readonly sealed?: ReadonlyArray<string> | null } = {},
) {
  const lacking = refusedFor(caller, permission, "store");
  if (lacking !== null) return lacking;
  const scope = readableNamespaces(caller, permission, namespace, organizationWide);
  if (scope.refused !== undefined) return scope.refused;
  return yield* runtimeAsk(caller.organization.id, query, scope.readable, sealed, through);
});

/**
 * Metrics come from Cloud's own ClickHouse, not from a Server. The permission and Environment checks are `runtimeRead`'s:
 * a read of one Service lands in its Namespace's Environment, and a token held to Environments hears of crash events
 * only in theirs.
 */
const metricsRead = Effect.fn("CallCloud.metricsRead")(function* (caller: Caller, query: Extract<CloudQuery, { query: "metrics" }>) {
  const lacking = refusedFor(caller, "metrics:read", "store");
  if (lacking !== null) return lacking;
  const scope = readableNamespaces(caller, "metrics:read", query.subject.kind === "service" ? query.subject.namespace : null, false);
  if (scope.refused !== undefined) return scope.refused;
  const read = yield* answerMetrics(caller.organization.id, query, yield* Clock.currentTimeMillis, scope.readable);
  if (read.type === "not_configured") return refused("conflict", "Metrics aren’t enabled on this Cloud.");
  if (read.type === "empty_range") return refused("invalid_argument", "The range ends at or before it starts.");
  return answer(read.answer);
});

const storedLogsRead = Effect.fn("CallCloud.storedLogsRead")(function* (caller: Caller, query: Extract<CloudQuery, { query: "stored_logs" }>) {
  const lacking = refusedFor(caller, "logs:read", "store");
  if (lacking !== null) return lacking;
  const scope = readableNamespaces(caller, "logs:read", query.namespace, false);
  if (scope.refused !== undefined) return scope.refused;
  if (query.cursor !== null && !isLogHistoryCursor(query.cursor)) return refused("invalid_argument", "That cursor didn't come from a logs answer.");
  const read = yield* answerStoredLogs(caller.organization.id, query, yield* Clock.currentTimeMillis);
  if (read === null) return refused("conflict", OBSERVE_NOT_CONFIGURED);
  return answer(read);
});

const ask = Effect.fn("CallCloud.ask")(function* (caller: Caller, query: CloudQuery, through: Through) {
  const organizationId = caller.organization.id;
  switch (query.query) {
    case "github_connection":
      yield* requireClaimed(organizationId, "github_connect");
      return yield* githubConnection(caller).pipe(Effect.map(({ ready, repositories, connect_url }) => answer({
        connected: ready,
        repositories: repositories.map(({ repository }) => repository),
        connect_at: connect_url,
        workflows: null,
      })));
    case "github_branches":
      return yield* githubBranches(caller, query.repository).pipe(Effect.map(answer));
    case "github_commits":
      return yield* githubCommits(caller, query.repository, query.branch).pipe(Effect.map(answer));
    case "servers": {
      // An Organization with no Servers yet lists none, as any empty list does; the agent's tool says how to add one.
      const lacking = refusedFor(caller, "servers:read", "store");
      if (lacking !== null) return lacking;
      const read = (yield* countOrganizationMachines(organizationId)) === 0
        ? answer<ServersAnswer>(noServers())
        : yield* runtimeRead(caller, query, "servers:read", null, through);
      const servers = read.ok ? asRecord(read.value) : null;
      if (query.only != null || servers == null) return read;
      return answer({ ...servers, adding: yield* readServersBeingAdded(organizationId) });
    }
    case "containers":
      return yield* runtimeRead(caller, query, "servers:read", query.namespace, through);
    case "metrics":
      return yield* metricsRead(caller, query);
    case "events":
      return refused("unavailable", NOT_IN_CLOUD);
    case "logs":
      if (caller.support !== null && !caller.support.logs) {
        return refused("forbidden", "This Organization doesn't show its container logs to Ployz support.");
      }
      return yield* runtimeRead(caller, query, "logs:read", query.namespace, through);
    case "stored_logs":
      if (caller.support !== null && !caller.support.logs) {
        return refused("forbidden", "This Organization doesn't show its container logs to Ployz support.");
      }
      return yield* storedLogsRead(caller, query);
    case "server_logs":
      // The support logs switch promises only Container output, so it never opens a Server's own logs.
      if (caller.support !== null) {
        return refused("forbidden", "Ployz support can't read an Organization's Server logs.");
      }
      // A Server's own processes log for every Environment it runs, so a token held to some may not read them.
      return yield* runtimeRead(caller, query, "logs:read", null, through, { organizationWide: true });
  }
});

export type CloudServices = Effect.Services<ReturnType<typeof ask>>;
type CloudError = Effect.Error<ReturnType<typeof ask>>;

const refusalOf = (error: CloudError) => {
  if (error instanceof StoreRefused) return refused(error.code, error.message, error.details);
  if (error instanceof NotFound) return refused("not_found", error.message);
  if (error instanceof Validation) return refused("invalid_argument", error.message);
  if (error instanceof Conflict) return error.message === SERVERS_UNANSWERED_MESSAGE ? unreachable() : refused("conflict", error.message);
  return refused("unavailable", "Cloud couldn't answer this. Try again.");
};

export const callCloud = (caller: Caller, call: CloudCall) =>
  Effect.gen(function* (): Effect.fn.Return<StoreResult<unknown>, CloudError, CloudServices> {
    return yield* ask(caller, call.ask, call.through);
  }).pipe(
    Effect.catch((error) => Effect.succeed(refusalOf(error))),
    Effect.withSpan("CallCloud", { attributes: { call: call.ask.query } }),
  );

