import "@tanstack/react-start/server-only";
import { INSTALL_ORIGIN } from "#/modules/machines/installer";
import type { MachineId, MachineName, MachineUpgradeAttempt, MachineUpgradeAttemptId } from "@ployz/sdk";
import { and, desc, eq, gte, inArray, isNotNull, lt, ne, notInArray, or, sql, type SQL } from "drizzle-orm";
import { Data, Effect, Schema } from "effect";
import { PostHog } from "#/modules/analytics/posthog.server";
import type { Actor } from "#/modules/identity/actor";
import { emitNotification, resolveNotification } from "#/modules/notifications/notifications.server";
import { organization } from "#/modules/organization/tables";
import { organizationPairing } from "#/modules/runtime/tables";
import { sendInngestEvent } from "#/modules/inngest/client";
import { type ServerUpgradeRequestedEventData, createCliServerUpgradeRequestedEvent, serverUpgradeRequested } from "#/modules/server-upgrade/server-upgrade.events";
import { enqueueEvent } from "#/modules/inngest/outbox.server";
import { isBuilding, serverStatus, sortServers } from "#/modules/machines/server-status";
import { requireAccess } from "#/modules/organization/access.server";
import { OrganizationRuntime, RUNTIME_ROWS_TIMEOUT_MS } from "#/modules/runtime/organization-runtime.server";
import { machineUpgradeAttemptId, rpcErrorCode, rpcErrorMessage } from "#/modules/runtime/ployz.server";
import {
  DEFAULT_SERVER_UPGRADE_SETTINGS,
  endEvidence,
  type EndEvidence,
  type FinalOutcome,
  isBehind,
  type LatestUpgrade,
  attemptState,
  type ReleaseChannel,
  releaseFromPointer,
  releaseLine,
  releaseLinesThrough,
  type ChannelReleases,
  serverUpgradeSettings,
  type RequestServerUpgradeInput,
  type ServerUpgradeSettingsChange,
  capitalize,
  type SkipReason,
  skipReason,
  upgradeProblem,
  UPGRADE_OBSERVATION_LIMIT_MS,
  type UpgradeTrigger,
} from "#/modules/server-upgrade/server-upgrade";
import { organizationServerUpgrades, serverUpgradeAttempt } from "#/modules/server-upgrade/tables";
import { SERVERS_UNANSWERED_MESSAGE, type StoreRefusal } from "#/lib/refusal";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { checkedNow } from "#/db/tables";

const POINTER_CACHE_MS = 5 * 60_000;
// ponytail: one process-wide cache of a public, tiny pointer per path; a handful of paths, nothing to evict.
const pointers = new Map<string, { readonly release: string | null; readonly readAt: number }>();

/** The Release Channel pointer could not be read; nothing is cached, so the next read tries again. */
export class ReleasePointerUnreadable extends Data.TaggedError("ReleasePointerUnreadable")<{
  readonly path: string;
  readonly cause: unknown;
}> {}

/** The GitHub release for a version couldn't be read, so its age is unknown; nothing is cached. */
export class ReleaseDateUnreadable extends Data.TaggedError("ReleaseDateUnreadable")<{
  readonly release: string;
  readonly cause: unknown;
}> {}

export class ServerUpgradeUnreachable extends Data.TaggedError("ServerUpgradeUnreachable")<{
  readonly operation: string;
  readonly cause: unknown;
}> {}

/**
 * The newest release on Release Channel `channel` for release line `line` (`v0`), the pointer the daemon reads; with
 * no line, the unscoped pointer the installer reads, which may name a newer line. Null when the line has no pointer
 * or it names no published version; fails when it can't be read. A read is cached for a few minutes, a failure never.
 */
export const channelRelease = Effect.fn("ServerUpgrade.channelRelease")(function* (channel: ReleaseChannel, line: string | null) {
  const path = line === null ? channel : `${line}/${channel}`;
  const cached = pointers.get(path);
  if (cached !== undefined && Date.now() - cached.readAt < POINTER_CACHE_MS) return cached.release;
  const release = yield* Effect.tryPromise({
    try: async (signal) => {
      const response = await fetch(`${INSTALL_ORIGIN}/${path}`, { signal: AbortSignal.any([signal, AbortSignal.timeout(5_000)]) });
      if (response.status === 404) return null;
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      return releaseFromPointer(await response.text());
    },
    catch: (cause) => new ReleasePointerUnreadable({ path, cause }),
  });
  pointers.set(path, { release, readAt: Date.now() });
  return release;
});

const RELEASES_URL = "https://api.github.com/repos/getployz/ployz/releases/tags";
const GithubRelease = Schema.Struct({ published_at: Schema.DateFromString });
// ponytail: a published release's date never changes; one entry per release Cloud has upgraded toward.
const publishedAt = new Map<string, number>();

/** When `release` was published on GitHub, in epoch ms. Cached for good once read; fails when it can't be read. */
const releasePublishedAt = Effect.fn("ServerUpgrade.releasePublishedAt")(function* (release: string) {
  const cached = publishedAt.get(release);
  if (cached !== undefined) return cached;
  const body = yield* Effect.tryPromise({
    try: async (signal) => {
      const response = await fetch(`${RELEASES_URL}/v${release}`, {
        headers: { accept: "application/vnd.github+json" },
        signal: AbortSignal.any([signal, AbortSignal.timeout(5_000)]),
      });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      return await response.json();
    },
    catch: (cause) => new ReleaseDateUnreadable({ release, cause }),
  });
  const { published_at } = yield* Schema.decodeUnknownEffect(GithubRelease)(body).pipe(
    Effect.mapError((cause) => new ReleaseDateUnreadable({ release, cause })),
  );
  const at = published_at.getTime();
  publishedAt.set(release, at);
  return at;
});

/** The Release Channel the Organization chose; no settings row reads as the default. */
export const organizationReleaseChannel = Effect.fn("ServerUpgrade.channel")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ channel: organizationServerUpgrades.channel }).from(organizationServerUpgrades)
    .where(eq(organizationServerUpgrades.organizationId, organizationId));
  return row?.channel ?? DEFAULT_SERVER_UPGRADE_SETTINGS.channel;
});

/**
 * Every release the upgrade lines read, at once: the newest on each channel for each release line, and the newest of
 * all. One read the page prefetches, so it renders its upgrade line in the first paint; a pointer that can't be read
 * is null and offers nothing.
 */
export const listChannelReleases = Effect.fn("ServerUpgrade.listChannelReleases")(function* (actor: Actor, input: { readonly organizationSlug: string }) {
  yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const read = (channel: ReleaseChannel, line: string | null) => channelRelease(channel, line).pipe(Effect.orElseSucceed(() => null));
  const newest = yield* read("stable", null);
  const lines = releaseLinesThrough(newest);
  const releases = (channel: ReleaseChannel) => Effect.forEach(lines, (line) => Effect.map(read(channel, line), (release) => [line, release] as const), { concurrency: "unbounded" })
    .pipe(Effect.map((entries) => Object.fromEntries(entries)));
  const [stable, beta] = yield* Effect.all([releases("stable"), releases("beta")], { concurrency: "unbounded" });
  return { newest, releases: { stable, beta } } satisfies ChannelReleases;
});

/** The Organization's upgrade settings; no settings row reads as the defaults. */
export const organizationServerUpgradeSettings = Effect.fn("ServerUpgrade.settings")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({
    id: organizationServerUpgrades.organizationId,
    automatic: organizationServerUpgrades.automatic,
    channel: organizationServerUpgrades.channel,
  }).from(organizationServerUpgrades).where(eq(organizationServerUpgrades.organizationId, organizationId));
  return serverUpgradeSettings(rows);
});

/** Each Server's latest Upgrade attempt in the Organization, keyed by Machine ID. */
export const listLatestServerUpgrades = Effect.fn("ServerUpgrade.listLatest")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const { drizzle } = yield* Database;
  const inOrganization = eq(serverUpgradeAttempt.organizationId, organization.id);
  const rows = yield* drizzle.selectDistinctOn([serverUpgradeAttempt.machineId], {
    machineId: serverUpgradeAttempt.machineId,
    attemptId: serverUpgradeAttempt.attemptId,
    outcome: serverUpgradeAttempt.outcome,
    stage: serverUpgradeAttempt.stage,
    error: serverUpgradeAttempt.error,
    fromVersion: serverUpgradeAttempt.fromVersion,
    targetVersion: serverUpgradeAttempt.targetVersion,
    skipped: serverUpgradeAttempt.skippedBecause,
    run: serverUpgradeAttempt.inngestRunId,
    startedAt: serverUpgradeAttempt.startedAt,
  }).from(serverUpgradeAttempt)
    .where(inOrganization)
    .orderBy(serverUpgradeAttempt.machineId, desc(serverUpgradeAttempt.startedAt));
  return {
    servers: Object.fromEntries(rows.map(({ machineId, startedAt, ...latest }) =>
      [machineId, { ...latest, startedAt: startedAt.toISOString() } satisfies LatestUpgrade])),
  };
});

/**
 * Upgrade and Try again on a Server page, Upgrade on the Servers page: the attempts are recorded before this answers,
 * so the page shows them at once. A Server that can't take one now refuses with the reason.
 */
export const requestServerUpgrade = Effect.fn("ServerUpgrade.request")(function* (
  actor: Actor,
  input: RequestServerUpgradeInput,
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  if (input.machineId === null) {
    const started = yield* requestRollout({ ...actor, organization }, undefined);
    return started.ok ? { ok: true } as const : started;
  }
  const planned = yield* planCliServerUpgrade({ organizationId: organization.id, userId: actor.userId }, { machineId: input.machineId, channel: undefined });
  if ("refusal" in planned) return planned;
  const started = yield* planned(crypto.randomUUID().replaceAll("-", ""));
  return started.ok ? { ok: true } as const : started;
});

const openSession = Effect.fn("ServerUpgrade.openSession")(function* (organizationId: string) {
  const session = yield* (yield* OrganizationRuntime).open(organizationId);
  if (session.status !== "connected") {
    return yield* new ServerUpgradeUnreachable({ operation: "open organization runtime", cause: session.status });
  }
  return session.connected;
});

/**
 * Every Server the entry lists online and idle, the only ones that can take an Upgrade, with its version. It reads
 * `ListMachines`, which every 0.3 and later entry serves, so an entry too old for runtime rows can still be upgraded.
 * The list says nothing of probes, so a Server reads online by its membership alone.
 */
const observeOnlineServers = Effect.fn("ServerUpgrade.observeOnline")(function* (organizationId: string) {
  const session = yield* openSession(organizationId);
  const { machines } = yield* session.listMachines().pipe(Effect.timeout(RUNTIME_ROWS_TIMEOUT_MS));
  return machines.flatMap(({ machine, membership }) =>
    serverStatus({ membership, building: isBuilding(machine.runtime), unanswered: false }) === "online"
      ? [{ id: machine.id, name: machine.name, version: machine.runtime.daemon_version }]
      : []);
}, Effect.scoped);

/** The name and version of an online, idle Server; null when it isn't observed online and idle (it can't take an Upgrade). */
export const observeUpgradeableServer = Effect.fn("ServerUpgrade.observe")(function* (organizationId: string, machineId: string) {
  const online = yield* observeOnlineServers(organizationId);
  const server = online.find(({ id }) => id === machineId);
  return server === undefined ? null : { name: server.name, version: server.version };
});

/**
 * The Organization's Halted releases: those whose latest attempt didn't succeed. A newer release has no
 * attempts, and a manual Upgrade of the release that succeeds becomes its latest, so either lifts the halt.
 */
const haltedReleases = Effect.fn("ServerUpgrade.halted")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const latest = yield* drizzle.selectDistinctOn([serverUpgradeAttempt.targetVersion], {
    target: serverUpgradeAttempt.targetVersion,
    outcome: serverUpgradeAttempt.outcome,
  }).from(serverUpgradeAttempt)
    .where(and(
      eq(serverUpgradeAttempt.organizationId, organizationId),
      isNotNull(serverUpgradeAttempt.targetVersion),
      notInArray(serverUpgradeAttempt.outcome, ["queued", "skipped"]),
    ))
    .orderBy(serverUpgradeAttempt.targetVersion, desc(serverUpgradeAttempt.startedAt));
  return new Set(latest.flatMap(({ target, outcome }) => target !== null && outcome !== "succeeded" ? [target] : []));
});

/**
 * Every Server observed online and idle on a release older than the newest on `channel` for its line, in name order:
 * a Server ahead of it (on a beta, after switching to Stable) isn't behind. An automatic rollout also skips a release
 * the Organization is halted on, one published less than `automaticUpgradeReleaseAgeMs` ago (72 hours unless
 * configured), and one that crosses from 0.3 to 0.4, which only a person starts.
 */
export const serversBehind = Effect.fn("ServerUpgrade.behind")(function* (
  organizationId: string,
  trigger: UpgradeTrigger,
  channel: ReleaseChannel,
) {
  const online = yield* observeOnlineServers(organizationId);
  const automatic = trigger === "automatic";
  const halted = automatic ? yield* haltedReleases(organizationId) : new Set<string>();
  const minimumAge = automatic ? (yield* AppConfig).automaticUpgradeReleaseAgeMs : 0;
  const behind: Array<{ readonly id: MachineId; readonly name: string; readonly version: string; readonly status: "online" }> = [];
  for (const server of online) {
    const line = releaseLine(server.version);
    const release = line === null ? null : yield* channelRelease(channel, line);
    if (release === null || !isBehind(server.version, release) || halted.has(release)) continue;
    if (minimumAge > 0 && Date.now() - (yield* releasePublishedAt(release)) < minimumAge) continue;
    behind.push({ ...server, status: "online" });
  }
  return sortServers(behind).map(({ id, name, version }) => ({ id, name, version }));
});

const unreadable = (error: Effect.Error<ReturnType<typeof serversBehind>>) =>
  error instanceof ServerUpgradeUnreachable || error instanceof ReleasePointerUnreadable || error instanceof ReleaseDateUnreadable;

const mintAttemptId = () => machineUpgradeAttemptId(crypto.randomUUID().replaceAll("-", ""));

/** A run that picks its own Servers (an automatic Rollout) queues every Server behind under its run; its legs in order. */
export const queueServersBehind = (request: Omit<ServerUpgradeRequestedEventData, "machineId">, channel: ReleaseChannel, inngestRunId: string) =>
  serversBehind(request.organizationId, request.trigger, channel).pipe(
    Effect.flatMap((behind) => {
      const servers = behind.map((server) => ({ ...server, attemptId: mintAttemptId() }));
      return queueUpgradeAttempts({ request, channel, servers, inngestRunId }).pipe(
        Effect.as(servers.map(({ id, attemptId }) => ({ machineId: id, attemptId }))),
      );
    }),
    Effect.catchIf(unreadable, (error) =>
      Effect.logInfo("The Cluster, a Release Channel pointer or a release's date can't be read; no Server is upgraded.", error)
        .pipe(Effect.as<Array<{ machineId: MachineId; attemptId: MachineUpgradeAttemptId }>>([]))),
  );

/**
 * Write the attempt's row before its request. Its target starts as the release `channel` names for the Server's line,
 * so an attempt whose request never gets an answer still halts that release; the Server's answer replaces it with
 * the exact version it resolved.
 */
export const recordUpgradeAttempt = Effect.fn("ServerUpgrade.record")(function* (input: {
  readonly request: ServerUpgradeRequestedEventData & { readonly machineId: MachineId };
  readonly attemptId: MachineUpgradeAttemptId;
  readonly channel: ReleaseChannel;
  readonly fromVersion: string;
  readonly inngestRunId: string;
  /** The name the caller showed for the Server, which its run keeps; null when it showed none. */
  readonly serverName: MachineName | null;
}) {
  const line = releaseLine(input.fromVersion);
  // An unreadable pointer leaves the target to the Server's answer.
  const expected = line === null ? null : yield* channelRelease(input.channel, line).pipe(Effect.orElseSucceed(() => null));
  const { drizzle } = yield* Database;
  yield* drizzle.insert(serverUpgradeAttempt).values({
    organizationId: input.request.organizationId,
    machineId: input.request.machineId,
    serverName: input.serverName || null,
    attemptId: input.attemptId,
    trigger: input.request.trigger,
    requestedByUserId: input.request.userId,
    channel: input.channel,
    fromVersion: input.fromVersion,
    targetVersion: expected,
    inngestRunId: input.inngestRunId,
    startedAt: sql`now()`,
  }).onConflictDoUpdate({
    target: [serverUpgradeAttempt.organizationId, serverUpgradeAttempt.machineId, serverUpgradeAttempt.attemptId],
    set: { inngestRunId: input.inngestRunId, startedAt: sql`now()`, outcome: "running", fromVersion: input.fromVersion, targetVersion: sql`coalesce(${expected}, ${serverUpgradeAttempt.targetVersion})` },
    setWhere: or(
      eq(serverUpgradeAttempt.outcome, "queued"),
      and(eq(serverUpgradeAttempt.outcome, "running"), ne(serverUpgradeAttempt.inngestRunId, input.inngestRunId)),
    ),
  });
});

/**
 * Queue a Rollout's attempts in the order it takes them, so every Server it takes shows as Queued at once. Each
 * starts when the run records it; a run that stops first marks the rest `stopped`.
 */
export const queueUpgradeAttempts = Effect.fn("ServerUpgrade.queue")(function* (input: {
  readonly request: Omit<ServerUpgradeRequestedEventData, "machineId">;
  readonly channel: ReleaseChannel;
  readonly servers: ReadonlyArray<{ readonly id: MachineId; readonly name: MachineName; readonly version: string; readonly attemptId: MachineUpgradeAttemptId }>;
  readonly inngestRunId: string;
}) {
  if (input.servers.length === 0) return;
  const { drizzle } = yield* Database;
  const rows = [];
  for (const [index, server] of input.servers.entries()) {
    const line = releaseLine(server.version);
    const expected = line === null ? null : yield* channelRelease(input.channel, line).pipe(Effect.orElseSucceed(() => null));
    rows.push({
      organizationId: input.request.organizationId,
      machineId: server.id,
      serverName: server.name || null,
      attemptId: server.attemptId,
      trigger: input.request.trigger,
      requestedByUserId: input.request.userId,
      channel: input.channel,
      fromVersion: server.version,
      targetVersion: expected,
      outcome: "queued" as const,
      inngestRunId: input.inngestRunId,
      // Queued in name order, a microsecond apart, so the newest attempt per Server stays the Rollout's.
      startedAt: sql`now() + make_interval(secs => ${index / 1_000_000})`,
    });
  }
  yield* drizzle.insert(serverUpgradeAttempt).values(rows).onConflictDoNothing();
});

/** Claim the queued attempts of a Rollout the request queued, so cancelling its run stops them. */
export const claimQueuedAttempts = Effect.fn("ServerUpgrade.claimQueued")(function* (organizationId: string, attemptIds: readonly string[], inngestRunId: string) {
  if (attemptIds.length === 0) return;
  const { drizzle } = yield* Database;
  yield* drizzle.update(serverUpgradeAttempt).set({ inngestRunId }).where(and(
    eq(serverUpgradeAttempt.organizationId, organizationId),
    inArray(serverUpgradeAttempt.attemptId, [...attemptIds]),
    eq(serverUpgradeAttempt.outcome, "queued"),
  ));
});

/**
 * End a queued or running attempt that never started on its Server as `skipped` with why, and tell the members unless
 * an earlier Server's failure stopped it, whose own notification says so. Whether this call ended it.
 */
export const skipUpgradeAttempt = Effect.fn("ServerUpgrade.skip")(function* (organizationId: string, attemptId: string, reason: SkipReason) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.update(serverUpgradeAttempt)
    .set({ outcome: "skipped", skippedBecause: reason, endedAt: sql`now()` })
    .where(and(attemptWhere(organizationId, attemptId), inArray(serverUpgradeAttempt.outcome, ["queued", "running"])))
    .returning();
  if (row === undefined) return false;
  if (reason !== "stopped") yield* noteUpgradeProblem(row);
  return true;
});

/** Every queued attempt `where` matches never starts: an earlier Server's failure, or the loss of its run, stopped the Rollout. */
export const stopQueuedAttempts = Effect.fn("ServerUpgrade.stopQueued")(function* (where: SQL | undefined) {
  const { drizzle } = yield* Database;
  const stopped = yield* drizzle.update(serverUpgradeAttempt)
    .set({ outcome: "skipped", skippedBecause: "stopped", endedAt: sql`now()` })
    .where(and(eq(serverUpgradeAttempt.outcome, "queued"), where))
    .returning({ id: serverUpgradeAttempt.id });
  return stopped.length;
});

/** The Inbox notification for a Server whose latest attempt needs a person; one per Server, replaced by each newer attempt. */
const noteUpgradeProblem = Effect.fn("ServerUpgrade.noteProblem")(function* (row: typeof serverUpgradeAttempt.$inferSelect) {
  const problem = upgradeProblem({
    name: row.serverName || row.machineId.slice(0, 12),
    fromVersion: row.fromVersion,
    targetVersion: row.targetVersion,
    outcome: row.outcome,
    stage: row.stage,
    error: row.error,
    skipped: row.skippedBecause,
  });
  if (problem === null) return;
  const { drizzle } = yield* Database;
  const [named] = yield* drizzle.select({ slug: organization.slug }).from(organization).where(eq(organization.id, row.organizationId));
  if (named === undefined) return;
  yield* emitNotification({
    organizationId: row.organizationId,
    kind: "upgrade-failed",
    dedupeKey: upgradeProblemKey(row.machineId),
    severity: problem.severity,
    title: problem.title,
    body: problem.body,
    target: { kind: "server", organizationSlug: named.slug, machineId: row.machineId },
    resourceKind: "server",
    resourceId: row.machineId,
  });
});

const upgradeProblemKey = (machineId: string) => `upgrade-failed:${machineId}`;

/** Postgres's clock, which stamps `startedAt`, so an attempt's age never mixes it with a web instance's. */
const postgresNow = sql`now()`.mapWith(serverUpgradeAttempt.startedAt);

const attemptWhere = (organizationId: string, attemptId: string) =>
  and(eq(serverUpgradeAttempt.organizationId, organizationId), eq(serverUpgradeAttempt.attemptId, attemptId));

/** Keep the exact target and the latest stage the Server reported on the row. */
const noteAttempt = Effect.fn("ServerUpgrade.note")(function* (organizationId: string, attempt: MachineUpgradeAttempt) {
  const { drizzle } = yield* Database;
  const stage = "stage" in attempt ? attempt.stage : undefined;
  yield* drizzle.update(serverUpgradeAttempt).set({ targetVersion: attempt.target, stage }).where(and(attemptWhere(organizationId, attempt.attempt_id), eq(serverUpgradeAttempt.outcome, "running")));
});

/**
 * Ask the Server to Upgrade along `channel`, never to an exact version. Busy (a build or another installation just
 * started) ends the attempt `skipped`: nothing started on the Server. A Server that refuses the request itself answers `refused`
 * with its reason, which ends the attempt.
 */
export const requestUpgradeOnServer = Effect.fn("ServerUpgrade.requestOnServer")(function* (input: {
  readonly organizationId: string;
  readonly machineId: string;
  readonly attemptId: MachineUpgradeAttemptId;
  readonly channel: ReleaseChannel;
}) {
  const session = yield* openSession(input.organizationId);
  const attempt = yield* session.requestMachineUpgrade(input.machineId, input.attemptId, input.channel).pipe(
    Effect.map((attempt) => ({ busy: false as const, attempt })),
    Effect.catchIf((error) => rpcErrorCode(error) === "conflict", () => Effect.succeed({ busy: true as const })),
    Effect.catchIf((error) => rpcErrorCode(error) === "forbidden", (error) =>
      Effect.succeed({ busy: false as const, refused: rpcErrorMessage(error) ?? "The Server refused the upgrade." })),
    Effect.mapError((cause) => new ServerUpgradeUnreachable({ operation: "request machine upgrade", cause })),
  );
  if ("refused" in attempt) return { refused: attempt.refused };
  if (attempt.busy) {
    yield* skipUpgradeAttempt(input.organizationId, input.attemptId, "busy");
    return null;
  }
  yield* noteAttempt(input.organizationId, attempt.attempt);
  return attempt.attempt;
}, Effect.scoped);

type AttemptOnServer = {
  readonly organizationId: string;
  readonly machineId: string;
  readonly attemptId: MachineUpgradeAttemptId;
  readonly channel: ReleaseChannel;
};

/**
 * The attempt as the Server reports it now, read by resending its request; null while it can't be read (its daemon
 * restarts mid-Upgrade).
 */
const resendUpgradeOnServer = Effect.fn("ServerUpgrade.resendOnServer")(function* (input: AttemptOnServer) {
  const session = yield* openSession(input.organizationId);
  const attempt = yield* session.requestMachineUpgrade(input.machineId, input.attemptId, input.channel);
  yield* noteAttempt(input.organizationId, attempt);
  return attempt;
}, Effect.scoped, Effect.catch((error) =>
  Effect.logInfo("The Upgrade attempt could not be read; polling again.", error).pipe(Effect.as(null))));

/**
 * One poll of a running attempt: `expired` once its row's `startedAt` is past the observation limit, as the hourly
 * sweep and the UI measure it, so a late outcome is not recorded over the unknown they already show; otherwise the
 * attempt as the Server reports it now, null while it can't be read.
 */
export const pollUpgradeOnServer = Effect.fn("ServerUpgrade.poll")(function* (input: AttemptOnServer) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ startedAt: serverUpgradeAttempt.startedAt, now: postgresNow }).from(serverUpgradeAttempt)
    .where(attemptWhere(input.organizationId, input.attemptId));
  if (row === undefined || attemptState({ outcome: "running", startedAt: row.startedAt }, row.now.getTime()) !== "running") return { kind: "expired" } as const;
  const attempt = yield* resendUpgradeOnServer(input);
  return attempt === null ? { kind: "unreadable" } as const : { kind: "read", attempt } as const;
});

/** The outcome to record for a terminal attempt; null while it still runs. */
export function finalOutcome(attempt: MachineUpgradeAttempt): ({ outcome: FinalOutcome } & EndEvidence) | null {
  switch (attempt.outcome) {
    case "accepted":
    case "running":
      return null;
    case "succeeded":
      return { outcome: "succeeded", ...endEvidence("succeeded", null, null) };
    case "failed":
      return { outcome: "failed", ...endEvidence("failed", attempt.stage, attempt.error) };
    case "interrupted":
      return { outcome: "interrupted", ...endEvidence("interrupted", attempt.stage, null) };
  }
}

/** A `server_upgrade_<outcome>` event's properties. */
type UpgradeEventProperties = {
  trigger: string;
  channel: string;
  from_version: string;
  to_version: string | null;
  total_seconds: number;
  stage?: string;
  error?: string;
};

/**
 * Record an attempt's outcome and send its one PostHog event. Only the write that ends a `running` row sends it, so
 * a retried step or a second closer never sends twice. Unknown keeps the last stage seen.
 */
export const finishUpgradeAttempt = Effect.fn("ServerUpgrade.finish")(function* (input: {
  readonly organizationId: string;
  readonly attemptId: string;
  readonly outcome: FinalOutcome;
  readonly stage: string | null;
  readonly error: string | null;
}) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.update(serverUpgradeAttempt).set({
    outcome: input.outcome,
    stage: input.outcome === "succeeded" ? null : sql`coalesce(${input.stage}, ${serverUpgradeAttempt.stage})`,
    error: input.error,
    endedAt: sql`now()`,
  }).where(and(attemptWhere(input.organizationId, input.attemptId), eq(serverUpgradeAttempt.outcome, "running"))).returning();
  if (row === undefined) return false;
  if (input.outcome === "succeeded") {
    yield* resolveNotification(input.organizationId, upgradeProblemKey(row.machineId));
  } else {
    yield* noteUpgradeProblem(row);
  }
  const properties: UpgradeEventProperties = {
    trigger: row.trigger,
    channel: row.channel,
    from_version: row.fromVersion,
    to_version: row.targetVersion,
    total_seconds: Math.round(((row.endedAt ?? row.startedAt).getTime() - row.startedAt.getTime()) / 1000),
  };
  const { stage, error } = endEvidence(input.outcome, row.stage, row.error);
  // PostHog gets only the evidence there is.
  if (stage !== null) properties.stage = stage;
  if (error !== null) properties.error = error;
  const posthog = yield* PostHog;
  // Automatic attempts belong to the Organization's system person; so does a manual one whose user was deleted.
  const userId = row.requestedByUserId ?? `system:${row.organizationId}`;
  if (row.requestedByUserId === null) {
    const [named] = yield* drizzle.select({ name: organization.name }).from(organization).where(eq(organization.id, row.organizationId));
    yield* posthog.identify(userId, { name: `${named?.name ?? row.organizationId} (system)`, is_system: true });
  }
  yield* posthog.capture({
    userId,
    event: `server_upgrade_${input.outcome}`,
    organizationId: row.organizationId,
    properties,
  });
  return true;
});

/** Close every attempt matching `where` that is still `running` as `unknown`; how many this call closed. */
const closeRunningAttempts = Effect.fn("ServerUpgrade.closeRunning")(function* (where: SQL | undefined) {
  const { drizzle } = yield* Database;
  const running = yield* drizzle.select({ organizationId: serverUpgradeAttempt.organizationId, attemptId: serverUpgradeAttempt.attemptId })
    .from(serverUpgradeAttempt)
    .where(and(eq(serverUpgradeAttempt.outcome, "running"), where));
  const closed = yield* Effect.forEach(running, (row) => finishUpgradeAttempt({ ...row, outcome: "unknown", stage: null, error: null }));
  return closed.filter(Boolean).length;
});

/**
 * A Rollout run that failed or was cancelled lost track of its attempts: each still `running` reads `unknown`, and
 * each still `queued` never starts.
 */
export const closeRunUpgradeAttempts = (inngestRunId: string) =>
  Effect.gen(function* () {
    const closed = yield* closeRunningAttempts(eq(serverUpgradeAttempt.inngestRunId, inngestRunId));
    yield* stopQueuedAttempts(eq(serverUpgradeAttempt.inngestRunId, inngestRunId));
    return closed;
  });

/** One Rollout's attempts: those it recorded in an Organization, or every one of an Inngest run. */
export type RolloutAttempts =
  | { readonly organizationId: string; readonly attemptIds: readonly string[] }
  | { readonly inngestRunId: string };

/** The Rollout's attempts that ended other than `succeeded`, oldest first, with their Organization; null when none did. */
export const readUpgradeFailures = Effect.fn("ServerUpgrade.readFailures")(function* (rollout: RolloutAttempts) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({
    organizationId: serverUpgradeAttempt.organizationId,
    attemptId: serverUpgradeAttempt.attemptId,
    machineId: serverUpgradeAttempt.machineId,
    trigger: serverUpgradeAttempt.trigger,
    fromVersion: serverUpgradeAttempt.fromVersion,
    targetVersion: serverUpgradeAttempt.targetVersion,
    outcome: serverUpgradeAttempt.outcome,
    stage: serverUpgradeAttempt.stage,
    error: serverUpgradeAttempt.error,
  }).from(serverUpgradeAttempt)
    .where(and(
      "inngestRunId" in rollout
        ? eq(serverUpgradeAttempt.inngestRunId, rollout.inngestRunId)
        : and(
          eq(serverUpgradeAttempt.organizationId, rollout.organizationId),
          inArray(serverUpgradeAttempt.attemptId, [...rollout.attemptIds]),
        ),
      inArray(serverUpgradeAttempt.outcome, ["failed", "interrupted", "unknown"]),
    ))
    .orderBy(serverUpgradeAttempt.startedAt);
  const failures = rows.flatMap(({ outcome, ...failure }) =>
    outcome === "failed" || outcome === "interrupted" || outcome === "unknown" ? [{ ...failure, outcome }] : []);
  const [first] = failures;
  if (first === undefined) return null;
  const [named] = yield* drizzle.select({ name: organization.name, slug: organization.slug }).from(organization)
    .where(eq(organization.id, first.organizationId));
  return named === undefined ? null : { organizationId: first.organizationId, organization: named, failures };
});

/** Each Server's name by machine id as the entry lists it, online or not; empty when the cluster doesn't answer. */
export const observeServerNames = (organizationId: string) =>
  Effect.gen(function* () {
    const session = yield* openSession(organizationId);
    const { machines } = yield* session.listMachines().pipe(Effect.timeout(RUNTIME_ROWS_TIMEOUT_MS));
    return new Map<string, string>(machines.map(({ machine }) => [machine.id, machine.name]));
  }).pipe(Effect.scoped, Effect.orElseSucceed(() => new Map<string, string>()));

/**
 * The hourly sweep: an attempt still `running` after the observation limit lost its Rollout run, so it reads
 * `unknown`; one still `queued` that long, in an Organization where nothing ran or ended since, never starts.
 */
export const closeStaleUpgradeAttempts = () =>
  Effect.gen(function* () {
    const limit = sql`${checkedNow()} - make_interval(secs => ${UPGRADE_OBSERVATION_LIMIT_MS / 1000})`;
    yield* stopQueuedAttempts(and(
      lt(serverUpgradeAttempt.startedAt, limit),
      sql`not exists (
        select 1 from server_upgrade_attempt recent
        where recent.organization_id = ${serverUpgradeAttempt.organizationId}
          and recent.outcome <> 'queued'
          and coalesce(recent.ended_at, recent.started_at) >= ${limit}
      )`,
    ));
    return yield* closeRunningAttempts(lt(serverUpgradeAttempt.startedAt, limit));
  });

/**
 * The Rollout runs with an attempt that ended `unknown` in the last `withinMs`, on Postgres's clock, which stamps the
 * end, so the sweep can mail them again on retry.
 */
export const listUnknownRollouts = Effect.fn("ServerUpgrade.listUnknown")(function* (withinMs: number) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.selectDistinct({ inngestRunId: serverUpgradeAttempt.inngestRunId }).from(serverUpgradeAttempt)
    .where(and(
      eq(serverUpgradeAttempt.outcome, "unknown"),
      gte(serverUpgradeAttempt.endedAt, sql`${checkedNow()} - make_interval(secs => ${withinMs / 1000})`),
    ));
  return rows.map(({ inngestRunId }) => inngestRunId);
});

/** Every Organization with a founded Cluster and automatic upgrades on (no settings row reads as the default). */
export const listAutomaticUpgradeOrganizationIds = Effect.fn("ServerUpgrade.listAutomatic")(function* () {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ id: organizationPairing.organizationId }).from(organizationPairing)
    .leftJoin(organizationServerUpgrades, eq(organizationServerUpgrades.organizationId, organizationPairing.organizationId))
    .where(and(
      isNotNull(organizationPairing.founderMachineId),
      sql`coalesce(${organizationServerUpgrades.automatic}, ${DEFAULT_SERVER_UPGRADE_SETTINGS.automatic})`,
    ));
  return rows.map(({ id }) => id);
});

/** "Upgrade automatically" and "Releases" in the Server upgrades dialog; `server_upgrade_policy_set` gates them. */
export const setServerUpgradeSettings = Effect.fn("ServerUpgrade.setSettings")(function* (
  organizationId: string,
  settings: ServerUpgradeSettingsChange,
) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.insert(organizationServerUpgrades).values({ organizationId, ...settings })
    .onConflictDoUpdate({ target: organizationServerUpgrades.organizationId, set: { ...settings, updatedAt: sql`now()` } })
    .returning({
      id: organizationServerUpgrades.organizationId,
      automatic: organizationServerUpgrades.automatic,
      channel: organizationServerUpgrades.channel,
    });
  // The switch sends `automatic` only when it flips; an extra Rollout queues behind the Organization's one and finds
  // nothing behind, and without a founded Cluster `listServersBehind` returns [].
  if (settings.automatic === true) {
    yield* sendInngestEvent(serverUpgradeRequested.create({ organizationId, machineId: null, trigger: "automatic", userId: null }));
  }
  // ponytail: an upsert always returns its row; the fallback only satisfies the type.
  return row ?? { id: organizationId, ...DEFAULT_SERVER_UPGRADE_SETTINGS, ...settings };
});

const UNCLAIMED = "";

/**
 * `server upgrade` from the signed-in CLI: one Server, along the Organization's Release Channel. A `channel` other than
 * the Organization's refuses `channel_mismatch` naming it. A running attempt on the Server answers for this request.
 */
const channelMismatch = (channel: ReleaseChannel, asked: string) => ({
  ok: false,
  refusal: { code: "channel_mismatch", message: `This Organization upgrades its Servers along ${channel}, not ${asked}.`, details: { channel } },
}) as const satisfies { ok: false; refusal: StoreRefusal };

export const planCliServerUpgrade = Effect.fn("ServerUpgrade.planCli")(function* (
  caller: { readonly organizationId: string; readonly userId: string },
  input: { readonly machineId: MachineId; readonly channel: string | undefined },
  serverName?: MachineName,
) {
  const channel = yield* organizationReleaseChannel(caller.organizationId);
  if (input.channel !== undefined && input.channel !== channel) return channelMismatch(channel, input.channel);
  const { drizzle } = yield* Database;
  const [running] = yield* drizzle.select({ attemptId: serverUpgradeAttempt.attemptId, outcome: serverUpgradeAttempt.outcome, startedAt: serverUpgradeAttempt.startedAt, now: postgresNow })
    .from(serverUpgradeAttempt)
    .where(and(
      eq(serverUpgradeAttempt.organizationId, caller.organizationId),
      eq(serverUpgradeAttempt.machineId, input.machineId),
      inArray(serverUpgradeAttempt.outcome, ["queued", "running"]),
    ))
    .orderBy(desc(serverUpgradeAttempt.startedAt))
    .limit(1);
  if (running !== undefined && ["queued", "running"].includes(attemptState(running, running.now.getTime()))) {
    return () => Effect.succeed({ ok: true, id: running.attemptId } as const);
  }
  const unavailable = (message: string) =>
    ({ ok: false, refusal: { code: "unavailable", message, details: null } }) as const satisfies { ok: false; refusal: StoreRefusal };
  const observed = yield* observeUpgradeableServer(caller.organizationId, input.machineId).pipe(Effect.option);
  if (observed._tag === "None") return unavailable(SERVERS_UNANSWERED_MESSAGE);
  if (observed.value === null) return unavailable("This Server is offline or busy with a build, so it can't upgrade now. Try again once it's online and idle.");
  const { version: from, name } = observed.value;
  return (attempt: string) => Effect.gen(function* () {
    const attemptId = machineUpgradeAttemptId(attempt);
    const request = { organizationId: caller.organizationId, machineId: input.machineId, trigger: "manual", userId: caller.userId, attemptId } as const;
    yield* recordUpgradeAttempt({ request, attemptId, channel, fromVersion: from, inngestRunId: UNCLAIMED, serverName: serverName || name });
    yield* enqueueEvent(createCliServerUpgradeRequestedEvent(request));
    return { ok: true, id: attemptId } as const;
  });
});

export const requestRollout = Effect.fn("ServerUpgrade.requestRollout")(function* (
  caller: Actor & { readonly organization: { readonly id: string; readonly slug: string } },
  asked: string | undefined,
) {
  const channel = yield* organizationReleaseChannel(caller.organization.id);
  if (asked !== undefined && asked !== channel) return channelMismatch(channel, asked);
  const read = yield* serversBehind(caller.organization.id, "manual", channel).pipe(Effect.catchIf(unreadable, () => Effect.succeed(null)));
  if (read === null) return { ok: false, refusal: { code: "unavailable", message: "Couldn't read your servers or the Release Channel, so nothing was upgraded. Try again.", details: null } } as const satisfies { ok: false; refusal: StoreRefusal };
  const live = yield* liveRollout(caller.organization.id);
  if (live.length > 0) return { ok: true, value: { channel, servers: live } } as const;
  const servers = read.map((server) => ({ ...server, attemptId: mintAttemptId() }));
  if (servers.length > 0) {
    const request = { organizationId: caller.organization.id, trigger: "manual", userId: caller.userId } as const;
    yield* queueUpgradeAttempts({ request, channel, servers, inngestRunId: UNCLAIMED });
    const attempts = servers.map(({ id, attemptId }) => ({ machineId: id, attemptId }));
    yield* enqueueEvent({ id: `server-rollout-${servers[0]?.attemptId}`, ...serverUpgradeRequested.create({ ...request, machineId: null, attempts }) });
  }
  return { ok: true, value: { channel, servers: servers.map(({ id, name, attemptId }) => ({ id, name, attempt: attemptId })) } } as const;
});

/** The Servers the Organization's Rollout under way still has queued or running, in its order, with their attempts. */
const liveRollout = Effect.fn("ServerUpgrade.liveRollout")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({
    id: serverUpgradeAttempt.machineId,
    name: serverUpgradeAttempt.serverName,
    attempt: serverUpgradeAttempt.attemptId,
    outcome: serverUpgradeAttempt.outcome,
    startedAt: serverUpgradeAttempt.startedAt,
    now: postgresNow,
  }).from(serverUpgradeAttempt)
    .where(and(eq(serverUpgradeAttempt.organizationId, organizationId), inArray(serverUpgradeAttempt.outcome, ["queued", "running"])))
    .orderBy(serverUpgradeAttempt.startedAt);
  return rows.filter((row) => attemptState(row, row.now.getTime()) !== "unknown")
    .map(({ id, name, attempt }) => ({ id, name: name ?? id.slice(0, 12), attempt }));
});

export const readCliServerUpgrade = Effect.fn("ServerUpgrade.readCli")(function* (organizationId: string, attemptId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({
    startedAt: serverUpgradeAttempt.startedAt,
    outcome: serverUpgradeAttempt.outcome,
    fromVersion: serverUpgradeAttempt.fromVersion,
    targetVersion: serverUpgradeAttempt.targetVersion,
    stage: serverUpgradeAttempt.stage,
    error: serverUpgradeAttempt.error,
    skipped: serverUpgradeAttempt.skippedBecause,
    name: serverUpgradeAttempt.serverName,
    machineId: serverUpgradeAttempt.machineId,
    now: postgresNow,
  }).from(serverUpgradeAttempt).where(attemptWhere(organizationId, attemptId));
  if (row === undefined) {
    return {
      state: "ended",
      code: "busy",
      message: "The Server was busy with a build or another Upgrade, or went offline, so it took no Upgrade.",
    } as const;
  }
  const outcome = attemptState(row, row.now.getTime());
  if (outcome === "queued" || outcome === "running") return { state: "running" } as const;
  if (outcome === "skipped") {
    const reason = row.skipped ?? "busy";
    return {
      state: "ended",
      code: "busy",
      message: `${capitalize(skipReason(reason, `Server ${row.name ?? row.machineId.slice(0, 12)}`))}, so it took no upgrade.`,
    } as const;
  }
  return {
    state: "finished",
    outcome,
    from_version: row.fromVersion,
    target_version: row.targetVersion,
    message: row.error ?? row.stage,
  } as const;
});
