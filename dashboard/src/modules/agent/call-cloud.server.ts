import "@tanstack/react-start/server-only";
import type { Act, AcceptedLoss, CloudQuery, CopiesAnswer, EnvironmentRef, MachineId, Operation, OperationsAnswer, OwnedNamespace, BackupsAnswer, ServersAnswer, Signed, SnapshotsAnswer, Subject, VolumeRun } from "@ployz/sdk";
import { Clock, Data, Effect } from "effect";
import { type StoreResult } from "#/modules/config-store/store.contract";
import { refused, SERVERS_UNANSWERED_MESSAGE, StoreRefused } from "#/lib/refusal";
import { readStore } from "#/modules/config-store/config-store.server";
import { environmentAsks, findService, namespaceEnvironments, owners, sealedNames, unreadable, unreadableEnvironment } from "#/modules/config-store/store-lookup.server";
import { githubBranches, githubCommits, githubConnection, GithubRepositories } from "#/modules/github/github-cli.server";
import { githubBuilds } from "#/modules/config-store/store-github-repositories.server";
import { type Caller, callerEnvironment } from "#/modules/identity/actor";
import { requireClaimed } from "#/modules/sandbox/claim-required.server";
import { clusterExpectation, countOrganizationMachines, loadOrganizationConnections, logForeignServers } from "#/modules/runtime/connections.server";

import type { ServerPolicyChange } from "#/modules/machines/server-policy";
import { asRecord } from "#/lib/json";
import { readServersBeingAdded } from "#/modules/machines/add-server/setup-failure.server";
import { answerMetrics } from "#/modules/metrics/agent-metrics.server";
import { OBSERVE_NOT_CONFIGURED } from "#/modules/observe-store/clickhouse.server";
import { answerStoredLogs } from "#/modules/runtime/agent-stored-logs.server";
import { isLogHistoryCursor } from "#/modules/runtime/log-history.server";
import { readActivity } from "#/modules/activity/activity.server";
import { admittedAt, type Admission } from "#/modules/operations/keyed.server";
import { dashedAttempt, operationsOn, serverNames, settledDrain } from "#/modules/operations/operation-history.server";
import {
  actService,
  cleanNamespace,
  drainServer,
  forgetServer,
  type OperationCall,
  removeServer,
  rollbackVolume,
  runVolume,
  setServer,
  refusedFor,
  upgradeBehind,
  upgradeServer,
} from "#/modules/operations/operations.server";
import { decide, landsIn } from "#/modules/policy/decide";
import { effective } from "#/modules/policy/effective";
import { hasApprover } from "#/modules/operations/gate.server";
import { OPERATIONS, VOLUME_OPERATIONS } from "#/modules/operations/operations";
import type { Permission } from "#/modules/organization/permissions";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { observeVolumeCopies, rpcErrorCode, sdkFailureMessage } from "#/modules/runtime/ployz.server";
import type { VolumeRunInput } from "#/modules/volume-run/volume-run";
import { dockerVolumeName } from "#/modules/runtime/naming";
import { refreshMirror } from "#/modules/volume-copies/mirror-sync/mirror-sync.refresh.server";
import { mirrorOnto, mirrorsOf, snapshotsOf } from "#/modules/volumes/volumes.server";
import { BACK_UP_REQUIRES, backUpVolume, backupsOfVolume } from "#/modules/backups/backups.server";
import { Conflict, NotFound, Validation } from "#/server/public-error";
import { unixSeconds } from "#/lib/time-range";

export type CloudCall = { readonly ask: CloudQuery } | { readonly act: Act };

const answer = <A>(value: A): StoreResult<A> => ({ ok: true, value });

const CONNECT_SERVERS = { fix: { fix: "connect_servers" } };
const unreachable = () => refused("unavailable", SERVERS_UNANSWERED_MESSAGE, CONNECT_SERVERS);
export const NO_SERVERS_MESSAGE = "This Organization has no servers yet. Add one from a terminal; staging still works without one.";
const noSuch = (what: string) => refused("not_found", `No such ${what}.`);

/** A failure before Cloud wrote anything, so the agent may retry without checking its runs. */
class BeforeWrite<E> extends Data.TaggedError("CallCloud.BeforeWrite")<{ readonly error: E }> {}
const beforeWrite = <A, E, R>(read: Effect.Effect<A, E, R>) => Effect.mapError(read, (error) => new BeforeWrite({ error }));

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

const runtimeAsk = (organizationId: string, query: CloudQuery, readable: ReadonlyArray<string> | null, sealed: ReadonlyArray<string> | null) =>
  Effect.gen(function* () {
    const connected = yield* session(organizationId);
    if (connected === null) return yield* notConnected(organizationId);
    return yield* connected.agentAsk(query, readable, sealed).pipe(
      Effect.map(answer),
      Effect.catch((error) => Effect.succeed(refused(rpcErrorCode(error) ?? "unavailable", sdkFailureMessage(error)))),
    );
  }).pipe(Effect.scoped);

/**
 * Volume `volumeId` and its Environment, or null when no Environment has it. An Environment the Store can't read stops
 * no other's Volumes; only a Volume found nowhere else, which may be in it, refuses naming it.
 */
const findVolume = Effect.fn("CallCloud.findVolume")(function* (organizationId: string, volumeId: string) {
  let unread: OwnedNamespace | undefined;
  const ids = yield* namespaceEnvironments(organizationId);
  for (const owned of yield* owners(organizationId)) {
    const environment: EnvironmentRef = { project: owned.project, environment: owned.environment };
    const volumes = yield* readStore(organizationId, { query: "volumes", environment }).pipe(
      Effect.map((read) => read.volumes),
      Effect.catchIf(unreadable, () => Effect.succeed(null)),
    );
    if (volumes === null) {
      unread ??= owned;
      continue;
    }
    const volume = volumes.find(({ id }) => id === volumeId);
    if (volume !== undefined) return { environment, environmentId: ids.get(owned.namespace) ?? null, name: volume.name };
  }
  if (unread !== undefined) return yield* unreadableEnvironment(unread);
  return null;
});

const copies = Effect.fn("CallCloud.copies")(function* (caller: Caller, namespace: string, only: string | null) {
  const organizationId = caller.organization.id;
  const owned = (yield* owners(organizationId)).find((row) => row.namespace === namespace);
  // Which Server holds a copy is a read of its Environment, refused before any Server is looked at.
  const refused = refusedFor(caller, "volumes:read", landsIn((yield* namespaceEnvironments(organizationId)).get(namespace) ?? null));
  if (refused !== null) return refused;
  if (owned === undefined) return noSuch("Namespace");
  const { volumes } = yield* readStore(organizationId, { query: "volumes", environment: { project: owned.project, environment: owned.environment } })
    .pipe(Effect.catchIf(unreadable, () => Effect.fail(unreadableEnvironment(owned))));
  const named = volumes.filter(({ name }) => only === null || name === only);
  const loaded = yield* loadOrganizationConnections(organizationId);
  if (loaded.kind !== "ready" || loaded.connections.length === 0) return yield* notConnected(organizationId);
  const observed = yield* observeVolumeCopies(loaded.connections, clusterExpectation(loaded));
  yield* logForeignServers(organizationId, observed.foreign);
  const names = yield* serverNames(organizationId, [...observed.copies.map((copy) => copy.machine_id), ...observed.unanswered]);
  const server = (machine: MachineId) => ({ machine, name: names.get(machine) ?? machine });
  const now = unixSeconds(Date.now());
  const mirrors = yield* mirrorsOf(organizationId, { project: owned.project, environment: owned.environment });
  return answer<CopiesAnswer>({
    volumes: named.map(({ id, name }) => {
      const held = observed.copies.filter((copy) => copy.name === dockerVolumeName(namespace, id));
      const writer = held.find(({ role }) => role !== "slot");
      const mirror = held.find(({ role }) => role === "slot");
      return {
        volume: name,
        writer: writer === undefined ? null : server(writer.machine_id),
        mirror: mirror === undefined ? null : { server: server(mirror.machine_id), synced_at: null },
        mirrors: mirrors.get(id) ?? [],
      };
    }),
    seen: {
      seen_by: null,
      observed_at: now,
      read_at: now,
      age_seconds: 0,
      from: "server",
      unanswered: observed.unanswered.map((machine) => names.get(machine) ?? machine),
    },
  });
});

const backups = Effect.fn("CallCloud.backups")(function* (caller: Caller, namespace: string, volume: string) {
  const read = yield* backupsOfVolume(caller, namespace, volume);
  if (read.state === "refused") return read.refusal;
  if (read.state === "no_namespace") return noSuch("Namespace");
  if (read.state === "unreachable") return unreachable();
  return answer<BackupsAnswer>(read.state === "no_bucket" ? { bucket: null, backups: [] } : {
    bucket: read.bucket.url,
    backups: read.backups.map((backup) => ({ digest: backup.manifest, tier: backup.tier, taken_at: backup.snappedAt, kept_until: backup.keptUntil })),
  });
});

const snapshots = Effect.fn("CallCloud.snapshots")(function* (caller: Caller, namespace: string, volume: string) {
  const organizationId = caller.organization.id;
  const owned = (yield* owners(organizationId)).find((row) => row.namespace === namespace);
  const lacking = refusedFor(caller, "volumes:read", landsIn((yield* namespaceEnvironments(organizationId)).get(namespace) ?? null));
  if (lacking !== null) return lacking;
  if (owned === undefined) return noSuch("Namespace");
  return answer<SnapshotsAnswer>(yield* snapshotsOf(organizationId, { project: owned.project, environment: owned.environment }, volume));
});

/**
 * The Namespaces `caller` may read with `permission`: null for a caller held to no Environments, who reads all. A read
 * of one Namespace lands in its Environment, so a token held to Environments reads only theirs. Such a token may not
 * make a read of no Namespace that is `organizationWide`; any other read of no Namespace describes only the Services
 * in its Environments.
 */
const readableNamespaces = Effect.fn("CallCloud.readableNamespaces")(function* (
  caller: Caller, permission: Permission, namespace: string | null, organizationWide: boolean,
) {
  if (callerEnvironment(caller) === undefined) return { readable: null } as const;
  const owned = yield* namespaceEnvironments(caller.organization.id);
  if (namespace !== null || organizationWide) {
    const refused = refusedFor(caller, permission, landsIn(namespace === null ? null : owned.get(namespace) ?? null));
    if (refused !== null) return { refused } as const;
  }
  return { readable: [...owned].filter(([, environment]) => refusedFor(caller, permission, landsIn(environment)) === null).map(([namespace]) => namespace) } as const;
});

const runtimeRead = Effect.fn("CallCloud.runtimeRead")(function* (
  caller: Caller, query: CloudQuery, permission: Permission, namespace: string | null,
  { organizationWide = false, sealed = null }: { readonly organizationWide?: boolean; readonly sealed?: ReadonlyArray<string> | null } = {},
) {
  const lacking = refusedFor(caller, permission, "store");
  if (lacking !== null) return lacking;
  const scope = yield* readableNamespaces(caller, permission, namespace, organizationWide);
  if (scope.refused !== undefined) return scope.refused;
  return yield* runtimeAsk(caller.organization.id, query, scope.readable, sealed);
});

/**
 * Metrics come from Cloud's own ClickHouse, not from a Server. The permission and Environment checks are `runtimeRead`'s:
 * a read of one Service lands in its Namespace's Environment, and a token held to Environments hears of crash events
 * only in theirs.
 */
const metricsRead = Effect.fn("CallCloud.metricsRead")(function* (caller: Caller, query: Extract<CloudQuery, { query: "metrics" }>) {
  const lacking = refusedFor(caller, "metrics:read", "store");
  if (lacking !== null) return lacking;
  const scope = yield* readableNamespaces(caller, "metrics:read", query.subject.kind === "service" ? query.subject.namespace : null, false);
  if (scope.refused !== undefined) return scope.refused;
  const read = yield* answerMetrics(caller.organization.id, query, yield* Clock.currentTimeMillis, scope.readable);
  if (read.type === "not_configured") return refused("conflict", "Metrics aren’t enabled on this Cloud.");
  if (read.type === "empty_range") return refused("invalid_argument", "The range ends at or before it starts.");
  return answer(read.answer);
});

const storedLogsRead = Effect.fn("CallCloud.storedLogsRead")(function* (caller: Caller, query: Extract<CloudQuery, { query: "stored_logs" }>) {
  const lacking = refusedFor(caller, "logs:read", "store");
  if (lacking !== null) return lacking;
  const scope = yield* readableNamespaces(caller, "logs:read", query.namespace, false);
  if (scope.refused !== undefined) return scope.refused;
  if (query.cursor !== null && !isLogHistoryCursor(query.cursor)) return refused("invalid_argument", "That cursor didn't come from a logs answer.");
  const read = yield* answerStoredLogs(caller.organization.id, query, yield* Clock.currentTimeMillis);
  if (read === null) return refused("conflict", OBSERVE_NOT_CONFIGURED);
  return answer(read);
});

const SEALED_REREADS = 2;

/**
 * Read container logs scrubbed under the names the Store holds Sealed. A Deploy may seal a new variable and start its
 * Container while the runtime is being read, so the names are read again afterwards; a name the read didn't scrub under
 * reruns the read with it, up to `SEALED_REREADS` times, and a set that never settles withholds the logs. Only growth
 * matters: a name that left the set left nothing unscrubbed.
 */
const logsRead = Effect.fn("CallCloud.logsRead")(function* (caller: Caller, query: Extract<CloudQuery, { query: "logs" }>) {
  const organizationId = caller.organization.id;
  let sealed = yield* sealedNames(organizationId, query.namespace);
  for (let rerun = 0; ; rerun++) {
    const used = sealed;
    const heard = yield* runtimeRead(caller, query, "logs:read", query.namespace, { sealed: used });
    if (used === null || !heard.ok) return heard;
    const fresh = yield* sealedNames(organizationId, query.namespace);
    if (fresh !== null && fresh.every((name) => used.includes(name))) return heard;
    if (rerun === SEALED_REREADS) {
      return refused("unavailable", "Sealed variables kept changing while the logs were read. Ask again.");
    }
    sealed = fresh === null ? null : [...new Set([...used, ...fresh])].sort((a, b) => a.localeCompare(b));
  }
});

const ask = Effect.fn("CallCloud.ask")(function* (caller: Caller, query: CloudQuery) {
  const organizationId = caller.organization.id;
  switch (query.query) {
    case "github_connection":
      yield* requireClaimed(organizationId, "github_connect");
      return yield* Effect.all([
        githubConnection(caller),
        query.workflows ? githubBuilds(caller).pipe(
          Effect.map((builds) => builds.repositories.map(({ repository, workflow }) => ({ repository, workflow }))),
          Effect.orElseSucceed(() => null),
        ) : Effect.succeed(null),
      ], { concurrency: 2 }).pipe(Effect.map(([{ ready, repositories, connect_url }, workflows]) => answer({
        connected: ready,
        repositories: repositories.map(({ repository }) => repository),
        connect_at: connect_url,
        workflows,
      })));
    case "github_branches":
      return yield* githubBranches(caller, query.repository).pipe(Effect.map(answer));
    case "github_commits":
      return yield* githubCommits(caller, query.repository, query.branch).pipe(Effect.map(answer));
    case "github_tree": {
      const { query: _, ...tree } = query;
      return yield* Effect.flatMap(GithubRepositories, (github) => github.tree(caller, tree)).pipe(Effect.map(answer));
    }
    case "github_file": {
      const { query: _, ...file } = query;
      return yield* Effect.flatMap(GithubRepositories, (github) => github.file(caller, file)).pipe(Effect.map(answer));
    }
    case "servers": {
      // An Organization with no Servers yet lists none, as any empty list does; the agent's tool says how to add one.
      const lacking = refusedFor(caller, "servers:read", "store");
      if (lacking !== null) return lacking;
      const read = (yield* countOrganizationMachines(organizationId)) === 0
        ? answer<ServersAnswer>(noServers())
        : yield* runtimeRead(caller, query, "servers:read", null);
      const servers = read.ok ? asRecord(read.value) : null;
      if (query.only != null || servers == null) return read;
      return answer({ ...servers, adding: yield* readServersBeingAdded(organizationId) });
    }
    case "containers":
      return yield* runtimeRead(caller, query, "servers:read", query.namespace);
    case "metrics":
      return yield* metricsRead(caller, query);
    case "events":
      return yield* readActivity(caller, query);
    case "copies":
      return yield* copies(caller, query.namespace, query.volume);
    case "snapshots":
      return yield* snapshots(caller, query.namespace, query.volume);
    case "backups":
      return yield* backups(caller, query.namespace, query.volume);
    case "operations": {
      const operations = yield* operationsOn(organizationId, query.subject, query.attempt, query.limit);
      const settled = query.subject.kind === "server" && query.attempt === null ? yield* settledDrain(organizationId, query.subject.machine, null) : null;
      return answer<OperationsAnswer>(settled === null ? { operations } : { operations, settled_drain: settled });
    }
    case "logs":
      if (caller.support !== null && !caller.support.logs) {
        return refused("forbidden", "This Organization doesn't show its container logs to Ployz support.");
      }
      return yield* logsRead(caller, query);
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
      return yield* runtimeRead(caller, query, "logs:read", null, { organizationWide: true });
    case "deploy_decision":
      return answer(yield* deployDecision(caller, query.environment, query.destroys));
  }
});

const deployDecision = Effect.fn("CallCloud.deployDecision")(function* (caller: Caller, environment: EnvironmentRef, destroys: boolean) {
  const organizationId = caller.organization.id;
  const place = yield* readStore(organizationId, { query: "namespace", environment });
  const row = effective(caller, "deploy", {
    lands: { environment: place.environment.id },
    approver: yield* hasApprover(organizationId),
    asks: (yield* environmentAsks(organizationId, place.environment.project, place.environment.id)) ?? {},
  });
  const decision = destroys && row.destroying !== null ? row.destroying : row;
  const reason = decision.effect === "deny" ? decision.reason ?? "This deploy is refused."
    : decision.effect === "allow" ? "This deploy is allowed."
    : decision.reason ?? "This deploy waits for a person to approve it by link.";
  return { decision: decision.effect, reason, rule: `${decision.rule.id} (${decision.rule.source})` };
});

const volumeRunInput = (run: Exclude<VolumeRun, { run: "mirror" | "rollback" | "back_up" }>, name: string): VolumeRunInput => {
  switch (run.run) {
    case "resize":
      return { kind: "resize", args: { maximum_bytes: run.maximum_bytes } };
    case "sync":
      return { kind: "sync", args: { full: run.full } };
    case "move":
      return { kind: "move", args: { to: run.to.name, machine: run.to.machine } };
    case "release":
      return { kind: "release", args: {} };
    case "remove_mirror":
      return { kind: "delete_mirror", args: { slot: null, confirmed_name: name, role: "any" } };
    case "restore":
      return { kind: "restore", args: { from: run.from.name, machine: run.from.machine } };
  }
};

export type SignedSteps = { readonly removal?: Signed | undefined; readonly copy?: Signed | undefined };

const MIRROR_REQUIRES = "servers:operate" satisfies Permission;

const lossOf = (action: Act["action"]): AcceptedLoss | null | undefined =>
  "loss" in action ? action.loss : action.action === "volume" && "loss" in action.run ? action.run.loss : undefined;

const policyChangeOf = (set: Extract<Act["action"], { action: "set_server" }>): ServerPolicyChange => ({
  ...(set.accepts_builds !== null && { acceptsBuilds: set.accepts_builds }),
  ...(set.accepts_services !== null && { acceptsServices: set.accepts_services }),
  ...(set.accepts_ingress === false && { acceptsIngress: false }),
  ...(set.build_concurrency.action === "automatic" && { buildConcurrency: "automatic" }),
  ...(set.build_concurrency.action === "set" && { buildConcurrency: set.build_concurrency.value }),
  ...(set.region !== undefined && { region: set.region.action === "set" ? set.region.value : null }),
  ...(set.pool !== undefined && { pool: set.pool.action === "set" ? set.pool.value : null }),
});

const act = Effect.fn("CallCloud.act")(function* (caller: Caller, { attempt, digest, action, approved: confirmed }: Act, approved: string | null, { removal, copy }: SignedSteps) {
  const organizationId = caller.organization.id;
  const call: OperationCall = {
    key: attempt, approved: approved ?? confirmed ?? null, loss: lossOf(action), removal, ...(caller.via === "agent" && { act: { digest, action } }),
  };
  const admitted = (admission: Admission | null, subject: Subject, what: string, serverName: string | null = null) => Effect.gen(function* () {
    if (admission === null) return noSuch(what);
    if (!admission.ok) return { ok: false, refusal: admission.refusal } as const;
    const id = dashedAttempt(admission.id);
    const [run] = yield* operationsOn(organizationId, subject, id, 1, serverName);
    const requested = run === undefined ? yield* admittedAt(organizationId, attempt) : null;
    return answer<Operation>(run ?? {
      attempt: id, run: what, state: "accepted", requested_at: unixSeconds(requested ?? new Date()), ended_at: null, reason: null, servers: [], kept: [], unanswered: [],
    });
  });
  switch (action.action) {
    case "service": {
      const lacking = refusedFor(caller, OPERATIONS[`service.${action.verb}`].requires, "store");
      if (lacking !== null) return lacking;
      const found = yield* beforeWrite(findService(organizationId, action.environment, action.service));
      if (found === null) return noSuch("Service");
      const admission = yield* actService(caller, { environmentId: action.environment, service: action.service, ...found, verb: action.verb, only: action.only, digest }, call);
      return yield* admitted(admission, { kind: "service", environment: action.environment, service: action.service }, "Service");
    }
    case "drain":
      return yield* admitted(yield* drainServer(caller, action.server.machine, call, action.server.name), { kind: "server", machine: action.server.machine }, "Server", action.server.name);
    case "upgrade":
      return yield* admitted(
        yield* upgradeServer(caller, { machineId: action.server.machine, channel: undefined }, call, action.server.name),
        { kind: "server", machine: action.server.machine },
        "Server",
        action.server.name,
      );
    case "upgrade_behind": {
      const started = yield* upgradeBehind(caller, undefined, call);
      if (!started.ok) return { ok: false, refusal: started.refusal } as const;
      const { channel, servers } = started.value;
      const now = unixSeconds(Date.now());
      return answer<Operation>({
        attempt: dashedAttempt(attempt),
        run: `upgrade every server behind ${channel}`,
        state: servers.length === 0 ? "done" : "accepted",
        requested_at: now,
        ended_at: servers.length === 0 ? now : null,
        reason: servers.length === 0 ? `No server online is behind ${channel}.` : null,
        servers: servers.map(({ name }) => ({ server: name, stopped: null, started: null, reason: null })),
        kept: [],
        unanswered: [],
      });
    }
    case "set_server": {
      if (action.accepts_ingress === true) return refused("invalid_argument", "Turn web traffic on from the Server page or the terminal.");
      return yield* admitted(
        yield* setServer(caller, action.server.machine, policyChangeOf(action), call),
        { kind: "server", machine: action.server.machine },
        `set ${action.server.name}`,
        action.server.name,
      );
    }
    case "clean":
      return yield* admitted(yield* cleanNamespace(caller, action.leftover, call), { kind: "leftover", namespace: action.leftover }, "leftover");
    case "remove_server": {
      // Before the Servers are asked what the removal loses, so a token that can't remove Servers hears why, not that they're down.
      const refused = refusedFor(caller, OPERATIONS["server.remove"].requires, "organization");
      if (refused !== null) return refused;
      const connected = yield* beforeWrite(session(organizationId));
      if (connected === null) return yield* beforeWrite(notConnected(organizationId));
      const { data_loss } = yield* beforeWrite(connected.dataLossIfMachineRemoved(action.server.machine));
      return yield* admitted(
        yield* removeServer(caller, action.server.machine, data_loss, call, action.server.name),
        { kind: "server", machine: action.server.machine },
        "Server",
        action.server.name,
      );
    }
    case "forget_server":
      return yield* admitted(
        yield* forgetServer(caller, action.server.machine, call, action.server.name),
        { kind: "server", machine: action.server.machine },
        "Server",
        action.server.name,
      );
    case "volume": {
      // Its Environment is known only once found; the permission is known now, so a token without it never waits on Servers.
      const { run } = action;
      const quickSync = run.run === "sync" && !run.full;
      const requires = quickSync ? OPERATIONS["volume.sync"].requires
        : run.run === "mirror" ? MIRROR_REQUIRES
        : run.run === "rollback" ? OPERATIONS["volume.rollback"].requires
        : run.run === "back_up" ? BACK_UP_REQUIRES
        : VOLUME_OPERATIONS[volumeRunInput(run, "").kind].requires;
      const lacking = refusedFor(caller, requires, "store");
      if (lacking !== null) return lacking;
      const found = yield* beforeWrite(findVolume(organizationId, action.volume));
      if (found === null) return noSuch("Volume");
      const now = unixSeconds(Date.now());
      if (run.run === "mirror") {
        const outside = refusedFor(caller, MIRROR_REQUIRES, landsIn(found.environmentId));
        if (outside !== null) return outside;
        yield* mirrorOnto(organizationId, found.environment, action.volume, run.to);
        return answer<Operation>({
          attempt: dashedAttempt(attempt), run: `mirror ${found.name}`, state: "done", requested_at: now, ended_at: now,
          reason: `${run.to.name} started a mirror of ${found.name} and copies it in the background.`, servers: [], kept: [], unanswered: [],
        });
      }
      if (run.run === "back_up") {
        const lands = landsIn(found.environmentId);
        const outside = refusedFor(caller, BACK_UP_REQUIRES, lands);
        if (outside !== null) return outside;
        const decision = decide(caller, "volume.backup", { lands });
        if (decision.effect === "deny") return refused("forbidden", decision.reason);
        const { name, done } = yield* backUpVolume(organizationId, found.environment, action.volume);
        const reason = done.state === "started" ? `Backing up ${name}; it shows in its backups once the upload ends.`
          : done.state === "already_running" ? `${name} is already backing up.`
          : `Nothing changed in ${name} since its last backup, so nothing was uploaded.`;
        return answer<Operation>({
          attempt: dashedAttempt(attempt), run: `backup ${name}`, state: "done", requested_at: now, ended_at: now,
          reason, servers: [], kept: [], unanswered: [],
        });
      }
      if (run.run === "rollback") {
        if (found.environmentId === null) return noSuch("Volume");
        const rolled = yield* rollbackVolume(caller, { volumeId: action.volume, environment: found.environment, environmentId: found.environmentId, snapshot: run.snapshot }, call, copy);
        if (!rolled.ok) return { ok: false, refusal: rolled.refusal } as const;
        return answer<Operation>({
          attempt: dashedAttempt(attempt), run: `rollback ${found.name}`, state: "done", requested_at: now, ended_at: now,
          reason: `Restored ${found.name} to ${run.snapshot} as new volume ${rolled.restored}, mounted in its place. Deploy to start on it.`, servers: [], kept: [], unanswered: [],
        });
      }
      if (quickSync) {
        const unsynced = refusedFor(caller, OPERATIONS["volume.sync"].requires, landsIn(found.environmentId));
        if (unsynced !== null) return unsynced;
        const synced = yield* refreshMirror({ userId: caller.userId, organizationId }, found.environment, action.volume);
        if (!synced.ok) return synced;
        return answer<Operation>({
          attempt: dashedAttempt(attempt), run: `sync ${found.name}`, state: "done", requested_at: now, ended_at: now,
          reason: synced.lines.join("\n"), servers: [], kept: [], unanswered: [],
        });
      }
      const input = { volumeId: action.volume, environment: found.environment, ...volumeRunInput(run, found.name) };
      return yield* admitted(yield* runVolume(caller, input, call), { kind: "volume", volume: action.volume }, "Volume");
    }
  }
}, Effect.scoped);

export type CloudServices = Effect.Services<ReturnType<typeof act>> | Effect.Services<ReturnType<typeof ask>>;
type CloudError = Effect.Error<ReturnType<typeof act>> | Effect.Error<ReturnType<typeof ask>>;

type Failure = CloudError extends infer E ? E extends BeforeWrite<infer Read> ? Read : E : never;

const refusalOf = (error: Failure, acting: boolean) => {
  if (error instanceof StoreRefused) return refused(error.code, error.message, error.details);
  if (error instanceof NotFound) return refused("not_found", error.message);
  if (error instanceof Validation) return refused("invalid_argument", error.message);
  if (error instanceof Conflict) return error.message === SERVERS_UNANSWERED_MESSAGE ? unreachable() : refused("conflict", error.message);
  return acting
    ? refused("unavailable", "Cloud couldn't finish this. It may have reached your servers; check its runs.", { writes: "unknown" })
    : refused("unavailable", "Cloud couldn't answer this. Try again.");
};

export const callCloud = (caller: Caller, call: CloudCall, approved: string | null = null, carried: SignedSteps = {}) =>
  Effect.gen(function* (): Effect.fn.Return<StoreResult<unknown>, CloudError, CloudServices> {
    return "act" in call ? yield* act(caller, call.act, approved, carried) : yield* ask(caller, call.ask);
  }).pipe(
    Effect.catch((error) => Effect.succeed(error instanceof BeforeWrite ? refusalOf(error.error, false) : refusalOf(error, "act" in call))),
    Effect.withSpan("CallCloud", { attributes: { call: "act" in call ? call.act.action.action : call.ask.query } }),
  );

