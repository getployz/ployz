import "@tanstack/react-start/server-only";
import type { Connection, MachineId, RowOp, RuntimeView } from "@ployz/sdk";
import { Cause, Clock, Context, Data, Deferred, type Duration, Effect, Exit, Fiber, FiberSet, Layer, Option, Result, Schedule, Schema, Scope } from "effect";
import {
  Ployz,
  PloyzProviderError,
  RpcError,
  type PloyzSession,
  type Settle,
} from "#/modules/runtime/ployz.server";
import { makeRuntimeHubs, type HubSession, type RuntimeHubHook, type RuntimeTap } from "#/modules/runtime/runtime-hub.server";
import {
  loadOrganizationConnections,
  logForeignServers,
  witnessPairing,
} from "#/modules/runtime/connections.server";
import type { RuntimeConnectionFailure } from "#/modules/runtime/runtime-connection-errors";
import { currentChangeCursor, readChangeWindow, type OrganizationChangeLogFailure } from "#/collections/change-log/change-log.server";
import { Database } from "#/server/database.server";
import { SecretEncryption } from "#/utils/encrypted-secret.server";

/**
 * How often a connected session reads its Organization's change log for pairing changes.
 * ponytail: one poll per session; move to one loop per instance when sessions reach the thousands.
 */
export const PAIRING_CHANGE_POLL = "1 second";
/** Consecutive failed pairing checks, one per poll, before a session closes because removals can't be seen. */
export const PAIRING_CHECK_FAILURE_LIMIT = 30;

/**
 * Ceiling on establishing a shared organization session. The SDK's own
 * `timeoutMs` bounds the whole session lifetime, which would cut long deploys,
 * so only the connect phase is bounded here. Interruption propagates to the
 * SDK through its AbortSignal.
 */
export const ORGANIZATION_CONNECT_TIMEOUT = "30 seconds";

/** How long Cloud waits for a Cluster's runtime rows to be ready when it reads the Cluster once. */
export const RUNTIME_ROWS_TIMEOUT_MS = 10_000;

const LOOK_ONCE_CLUSTER_MS = 5_000;

export const PAIRING_RECHECK_TIMEOUT = "5 seconds";

/**
 * How long a plan may spend reading the Cluster, all its reads together. The CLI gives the whole request 60 seconds,
 * and a plan that opens two sessions could otherwise spend a connect and a frame ceiling on each.
 */
export const PLAN_CLUSTER_BUDGET_MS = 45_000;

/**
 * The Cluster time an effect may still spend: it runs only while one of its Cluster reads is in flight, so database
 * and Store reads between them spend none of it. Null for a run step or a page, whose reads keep only their own ceilings.
 */
type ClusterTime = { readonly budgetMs: number; spentMs: number; reading: number; since: number };

export const ClusterBudget = Context.Reference<ClusterTime | null>("ployz/ClusterBudget", { defaultValue: () => null });

/**
 * The Cluster time a short-lived session gets to close when its caller reads the Cluster under its own ceilings. Past
 * it, the connection is aborted and the close goes on in the background.
 */
export const SESSION_CLOSE_CLUSTER_MS = 2_000;

/** A read found the Cluster budget spent, or the budget ran out while it waited: `inFlight`, so what it asked may have landed. */
export class ClusterOutOfTime extends Data.TaggedError("ClusterOutOfTime")<{ readonly inFlight: boolean }> {}

/** `self` with `budgetMs` of Cluster time across all its Cluster reads. */
export const withClusterBudget = (budgetMs: number) => <A, E, R>(self: Effect.Effect<A, E, R>) =>
  Effect.suspend(() => self.pipe(Effect.provideService(ClusterBudget, { budgetMs, spentMs: 0, reading: 0, since: 0 })));

const timeLeft = (time: ClusterTime, now: number) => time.budgetMs - time.spentMs - (time.reading > 0 ? now - time.since : 0);

/** Fails when the Cluster time is already spent, so an effect that leads up to a Cluster read does none of its work first. */
export const requireClusterTime = Effect.gen(function* () {
  const time = yield* ClusterBudget;
  if (time !== null && timeLeft(time, yield* Clock.currentTimeMillis) <= 0) return yield* new ClusterOutOfTime({ inFlight: false });
});

/**
 * One Cluster read, cut on top of its own ceiling when its budget runs out. Only an SDK call goes through here, never a
 * pooled SQL query: interrupting one makes the SQL client send pg_cancel_backend later, which can cancel whatever
 * statement that connection runs next.
 */
export const clusterRead = <A, E, R>(read: Effect.Effect<A, E, R>): Effect.Effect<A, E | ClusterOutOfTime, R> =>
  Effect.gen(function* () {
    const time = yield* ClusterBudget;
    if (time === null) return yield* read;
    const now = yield* Clock.currentTimeMillis;
    const left = timeLeft(time, now);
    if (left <= 0) return yield* new ClusterOutOfTime({ inFlight: false });
    if (time.reading === 0) time.since = now;
    time.reading += 1;
    return yield* read.pipe(
      Effect.timeoutOrElse({ duration: left, orElse: () => Effect.fail(new ClusterOutOfTime({ inFlight: true })) }),
      Effect.ensuring(Effect.map(Clock.currentTimeMillis, (end) => {
        time.reading -= 1;
        if (time.reading === 0) time.spentMs += end - time.since;
      })),
    );
  });

/** `self` run to its end in a fiber of its own, uninterrupted, while its caller waits for it only `duration`: None past it. */
const finishedAloneWithin = (duration: Duration.Input) => <A, E, R>(self: Effect.Effect<A, E, R>) => Effect.gen(function* () {
  const running = yield* Effect.forkDetach(Effect.uninterruptible(self));
  return yield* Fiber.join(running).pipe(Effect.timeoutOption(duration));
});

export type ConnectedRuntimeClient = PloyzSession;

export type ScopedRuntimeClientSession =
  | { readonly status: "connected"; readonly connected: ConnectedRuntimeClient }
  | { readonly status: "no_connection" }
  | {
      readonly status: "unreachable";
      readonly error: PloyzProviderError | null;
    };

/** Which paired Servers a session may enter by: only one, or any but one. Without it, any. */
export type RuntimeEntry = { readonly only: MachineId } | { readonly avoiding: MachineId };

/**
 * `shared` joins the session other callers of the Organization hold open, rather than dialing a new one; it closes once
 * the last of them lets go. Its entry is any Server, and a call none of its Servers answers ends it for later callers.
 * Only its `observeEnrollment` and `register` say so, so only enrollment shares one.
 */
export type RuntimeOpen = { readonly shared?: boolean };

export type RuntimeRowsRead =
  | { readonly kind: "rows"; readonly view: RuntimeView }
  | { readonly kind: "unpaired" }
  | { readonly kind: "unreachable" };

/** The Register refusals enrollment names: the entry answered, so its session still works. */
const isRegisterRefusal = Schema.is(Schema.Struct({
  details: Schema.Union([
    Schema.Struct({ reason: Schema.Literals(["join_already_admitted", "member_removed", "identity_conflict"]) }),
    Schema.Struct({ capability: Schema.Literals(["ployz.machine.join.device-approval.v1", "ployz.cluster.doors.v1"]) }),
  ]),
}));

/** A Register the entry refused for a reason enrollment names, as a join awaiting approval is. Anything else may be the transport's. */
const refusedRegister = (cause: unknown) => cause instanceof RpcError && !cause.unanswered && cause.code !== "unavailable" && isRegisterRefusal(cause);

export interface OrganizationRuntimeService {
  readonly cancel: (organizationId: string, generation: string) => Effect.Effect<void>;
  readonly open: (
    organizationId: string,
    entry?: RuntimeEntry,
    options?: RuntimeOpen,
  ) => Effect.Effect<ScopedRuntimeClientSession, Error, Scope.Scope>;
  /**
   * The Cluster's runtime rows, read from a stream issued after the call arrived. Calls that overlap while the read
   * is still connecting share its one dial and stream; each waits within its own Cluster budget.
   */
  readonly rows: (organizationId: string) => Effect.Effect<RuntimeRowsRead, Error | RuntimeConnectionFailure | ClusterOutOfTime>;
  /** Attach a tab to the Organization's runtime hub until the scope closes (see `makeRuntimeHubs`). */
  readonly attach: (organizationId: string, tap: RuntimeTap) => Effect.Effect<void, never, Scope.Scope>;
}

export class OrganizationRuntime extends Context.Service<
  OrganizationRuntime,
  OrganizationRuntimeService
>()("ployz/OrganizationRuntime") {}

type LoadConnections = (
  organizationId: string,
) => Effect.Effect<
  | { readonly kind: "missing" }
  | {
    readonly kind: "ready";
    readonly generation: string;
    readonly connections: readonly Connection[];
    /** The Sealing public key Cloud recorded for this pairing, which every entry must hold; absent while it has none. */
    readonly sealingPublicKey?: string | null;
  },
  Error
>;

/**
 * The pairing a read finds when it arrives: its generation and the Sealing public key Cloud recorded for it, null
 * while it has none. Null while unpaired or being removed.
 */
export type PairingWitness = (
  organizationId: string,
) => Effect.Effect<{ readonly generation: string; readonly sealingPublicKey: string | null } | null, Error>;

/** The change log as a session watches its pairing: where to start, and whether `organization_pairing` changed since. */
export type PairingChanges = {
  readonly current: Effect.Effect<string, OrganizationChangeLogFailure>;
  readonly changedSince: (
    organizationId: string,
    since: string,
  ) => Effect.Effect<{ readonly cursor: string; readonly changed: boolean }, OrganizationChangeLogFailure>;
};

/** What a record reads of a fold's rows: the Machines, optional Volumes, and which keys didn't decode. */
export type MachineRows = Pick<RuntimeView, "machines" | "incomplete"> & {
  readonly volumes?: RuntimeView["volumes"];
};

export type RuntimeRecordKind = "machine" | "volume";

/**
 * One thing Cloud keeps from the runtime rows its Organization's folds hold. `generation` is the pairing the fold
 * read them under. `write` settles them, or asks a job to finish what it can't observe, as an Inngest send does.
 * `kinds` names which row kinds trigger this record (defaults to `["machine"]`).
 */
export type RuntimeRecord = {
  readonly kinds?: readonly RuntimeRecordKind[];
  readonly write: (organizationId: string, generation: string, rows: MachineRows) => Effect.Effect<"settled" | "asked", Error>;
};

/** How long a record that asked waits before it is written again, doubling each time it asks again, up to the ceiling. */
export const RECORD_REASK_MS = 60_000;
export const RECORD_REASK_CEILING_MS = 3_600_000;

/** Whether `ops` change a Machine row. */
export const touchesMachines = (ops: readonly RowOp[]) => ops.some((op) => op.kind === "machine");

const touchedRecordKinds = (ops: readonly RowOp[]): readonly RuntimeRecordKind[] => {
  const kinds: RuntimeRecordKind[] = [];
  if (ops.some((op) => op.kind === "machine")) kinds.push("machine");
  if (ops.some((op) => op.kind === "volume")) kinds.push("volume");
  return kinds;
};

/**
 * Hands the Machine rows of every fold in the process, the hubs' and the pinned reads', to every record, off the read
 * that folded them: the read never waits on the write, so no deadline of the read's reaches the SQL. A fold hands its
 * rows over only when a Machine row changed. Each Organization writes in one fiber of the layer's scope at a time;
 * rows handed over during a write coalesce into the latest, written next. A record whose write asked is not written
 * again for `RECORD_REASK_MS`, twice that each time it asks again, up to `RECORD_REASK_CEILING_MS`; then it is written
 * with the latest rows, in case the job never finished, but only while the fold that handed them is live. Rows kept
 * from a read that ended may predate a Server that joined since, so they wait for the next fold's. A failed write is
 * logged and retried by the next change. A new pairing generation forgets the waits. When the layer closes, the write in flight finishes
 * and the rest are dropped.
 */
export const makeRuntimeRecorder = Effect.fnUntraced(function* (records: readonly RuntimeRecord[]) {
  const run = yield* FiberSet.makeRuntime<never>();
  const clock = yield* Clock.Clock;
  type Asked = { readonly until: number; readonly wait: number };
  type Organization = {
    generation: string; rows?: MachineRows; hub?: { rows: MachineRows; live: () => boolean };
    due: Set<RuntimeRecord>; asked: Map<RuntimeRecord, Asked>; writing: boolean;
  };
  const organizations = new Map<string, Organization>();
  const writeAll = (organizationId: string, organization: Organization): Effect.Effect<void> => Effect.gen(function* () {
    for (;;) {
      // Clears `writing` in the same step that finds nothing due, so rows handed over meanwhile start a new write.
      const next = yield* Effect.sync(() => {
        const { rows, generation } = organization;
        const due = [...organization.due];
        organization.due.clear();
        if (due.length === 0 || rows === undefined) organization.writing = false;
        return rows === undefined || due.length === 0 ? null : { rows, generation, due };
      });
      if (next === null) return;
      for (const record of next.due) {
        const outcome = yield* record.write(organizationId, next.generation, next.rows).pipe(
          Effect.catchCause((cause) => Effect.logWarning("Runtime rows not recorded", cause).pipe(Effect.as("failed" as const))),
          // Uninterruptible like the pairing check, since interrupting pooled SQL can cancel a later statement.
          Effect.uninterruptible,
        );
        if (outcome !== "asked" || organization.generation !== next.generation) {
          if (outcome === "settled") organization.asked.delete(record);
          continue;
        }
        const previous = organization.asked.get(record);
        const wait = previous === undefined ? RECORD_REASK_MS : Math.min(2 * previous.wait, RECORD_REASK_CEILING_MS);
        organization.asked.set(record, { until: clock.currentTimeMillisUnsafe() + wait, wait });
        const generation = next.generation;
        run(Effect.sleep(wait).pipe(Effect.andThen(Effect.sync(() => {
          // Kept rows from a read that ended may predate a Server that joined since; only a live fold's are current.
          const { hub } = organization;
          if (organization.generation !== generation || hub === undefined || !hub.live()) return;
          organization.rows = hub.rows;
          organization.due.add(record);
          start(organizationId, organization);
        }))));
      }
    }
  });
  const start = (organizationId: string, organization: Organization) => {
    if (organization.writing) return;
    organization.writing = true;
    run(writeAll(organizationId, organization));
  };
  return (
    organizationId: string,
    generation: string,
    rows: MachineRows,
    live?: () => boolean,
    touched: readonly RuntimeRecordKind[] = ["machine"],
  ) => {
    let organization = organizations.get(organizationId);
    if (organization === undefined || organization.generation !== generation) {
      organization = { generation, due: new Set(), asked: new Map(), writing: false };
      organizations.set(organizationId, organization);
    }
    organization.rows = rows;
    // Only a live fold's rows are replayed later: a one-shot read's may already be older than the hub's.
    if (live !== undefined) organization.hub = { rows, live };
    const now = clock.currentTimeMillisUnsafe();
    for (const record of records) {
      const wants = record.kinds ?? ["machine"];
      if (!wants.some((kind) => touched.includes(kind))) continue;
      const asked = organization.asked.get(record);
      if (asked === undefined || asked.until <= now) organization.due.add(record);
    }
    start(organizationId, organization);
  };
});

export type RuntimeRecorder = Effect.Success<ReturnType<typeof makeRuntimeRecorder>>;

/** `session`, whose folds hand their Machine and Volume rows to `record` whenever one changed. */
function recordingRows(session: PloyzSession, record: (rows: MachineRows, touched: readonly RuntimeRecordKind[]) => void): PloyzSession {
  return {
    ...session,
    runtimeRows: (timeoutMs, settle, observe) => session.runtimeRows(timeoutMs, settle, (ops, fold) => {
      observe?.(ops, fold);
      const touched = touchedRecordKinds(ops);
      if (touched.length === 0) return;
      const { machines, volumes, incomplete } = fold.view();
      record({ machines, volumes, incomplete }, touched);
    }),
  };
}

export function makeOrganizationRuntimeLayer(
  loadConnections: LoadConnections,
  pairingChanges: PairingChanges,
  records: readonly RuntimeRecord[] = [],
  hook: RuntimeHubHook = () => () => undefined,
  witness: PairingWitness = (organizationId) => Effect.map(loadConnections(organizationId), (access) =>
    access.kind === "missing" ? null : { generation: access.generation, sealingPublicKey: access.sealingPublicKey ?? null }),
) {
  return Layer.effect(
    OrganizationRuntime,
    Effect.gen(function* () {
      const ployz = yield* Ployz;
      const record = yield* makeRuntimeRecorder(records);
      const layerScope = yield* Effect.scope;
      const layerContext = yield* Effect.context<never>();
      type Session = {
        scope: Scope.Closeable;
        generation?: string;
        removed: Set<string>;
        closed: boolean;
      };
      const sessions = new Map<string, Set<Session>>();
      type Witnessed = NonNullable<Effect.Success<ReturnType<PairingWitness>>>;
      const samePairing = (a: Witnessed, b: Witnessed) => a.generation === b.generation && a.sealingPublicKey === b.sealingPublicKey;
      type Cohort = {
        readonly witnessed: Witnessed;
        joinable: boolean;
        removed: boolean;
        leases: number;
        leader?: Fiber.Fiber<unknown, unknown>;
        readonly clusterClockStarts: Deferred.Deferred<void>;
        readonly clusterClockStops: Deferred.Deferred<void>;
        readonly read: Deferred.Deferred<RuntimeRowsRead, Error | RuntimeConnectionFailure>;
      };
      const cohorts = new Map<string, Set<Cohort>>();
      const close = (session: Session) => Effect.suspend(() => {
        session.closed = true;
        return Scope.close(session.scope, Exit.void);
      });
      const cancel = Effect.fn("OrganizationRuntime.cancel")(function* (organizationId: string, generation: string) {
        for (const cohort of cohorts.get(organizationId) ?? []) {
          if (cohort.witnessed.generation !== generation) continue;
          cohort.removed = true;
          cohort.joinable = false;
        }
        const active = sessions.get(organizationId);
        if (!active) return;
        yield* Effect.forEach([...active], (session) => {
          session.removed.add(generation);
          return session.generation === generation ? close(session) : Effect.void;
        }, { concurrency: "unbounded", discard: true });
      });
      // Removal disables the pairing (an update) before deleting it, so any pairing change
      // re-checks it; only removal or a new generation closes the session.
      const watchPairing = (organizationId: string, session: Session, since: string) => {
        let cursor = since;
        return Effect.gen(function* () {
          const changes = yield* pairingChanges.changedSince(organizationId, cursor);
          if (changes.changed) {
            const access = yield* loadConnections(organizationId);
            if (access.kind === "missing" || access.generation !== session.generation) yield* close(session);
          }
          // Advanced only once the change is checked, so a retried check still sees it.
          cursor = changes.cursor;
        }).pipe(
          // Closing the caller's scope interrupts this watcher. Interrupting a pooled query makes the
          // SQL client send pg_cancel_backend later, which can cancel whatever statement that
          // connection runs next; so a check finishes, and only the sleep between checks is interrupted.
          Effect.uninterruptible,
          // A brief database hiccup must not close the session and cancel the Drain running through it.
          Effect.retry({
            schedule: Schedule.spaced(PAIRING_CHANGE_POLL),
            times: PAIRING_CHECK_FAILURE_LIMIT - 1,
            while: () => !session.closed,
          }),
          Effect.repeat({ schedule: Schedule.spaced(PAIRING_CHANGE_POLL), while: () => !session.closed }),
          // Removals are unobservable until the log is readable again, so a lasting outage fails closed.
          Effect.catch((error) => Effect.logWarning("Pairing change checks kept failing; closing the session.", error).pipe(
            Effect.andThen(close(session)),
          )),
        );
      };
      type Loaded = { readonly cursor: string; readonly access: Effect.Success<ReturnType<LoadConnections>> };
      // Taken before loading, so a change committed while loading is still seen. Uninterruptible for the same reason as
      // the watcher: the cancel race in `openSession` can interrupt it.
      const load = (organizationId: string) => Effect.gen(function* () {
        const cursor = yield* Effect.uninterruptible(pairingChanges.current);
        return { cursor, access: yield* loadConnections(organizationId) } satisfies Loaded;
      });
      const openSession = Effect.fn("OrganizationRuntime.open")(function* (
        organizationId: string, entry: RuntimeEntry | undefined, closed: Effect.Effect<void>, loading?: Effect.Effect<Loaded, Error>,
        { closeWithin = clusterRead, watchPairing: watched = true }: { readonly closeWithin?: typeof clusterRead; readonly watchPairing?: boolean } = {},
      ) {
          const parent = yield* Effect.scope;
          const scope = yield* Scope.fork(parent);
          const cancelled = yield* Deferred.make<void>();
          const session: Session = { scope, removed: new Set(), closed: false };
          const scopes = sessions.get(organizationId) ?? new Set<Session>();
          scopes.add(session);
          sessions.set(organizationId, scopes);
          yield* Scope.addFinalizer(scope, Effect.gen(function* () {
            session.closed = true;
            scopes.delete(session);
            if (sessions.get(organizationId) === scopes && scopes.size === 0) {
              sessions.delete(organizationId);
            }
            yield* closed;
            yield* Deferred.succeed(cancelled, undefined);
          }));
          const noConnection: HubSession = { status: "no_connection" };
          return yield* Effect.gen(function* () {
            const { cursor, access } = yield* (loading ?? load(organizationId));
            if (session.closed || access.kind === "missing") return noConnection;
            session.generation = access.generation;
            if (session.removed.has(access.generation)) {
              yield* close(session);
              return noConnection;
            }
            const connections = entry === undefined
              ? access.connections
              : access.connections.filter((connection) => "only" in entry
                ? connection.machine_id === entry.only
                : connection.machine_id !== entry.avoiding);
            if (entry !== undefined && connections.length === 0) return noConnection;
            if (connections.length === 0) {
              return { status: "unreachable", generation: access.generation, error: null } satisfies HubSession;
            }
            // A close spends the caller's Cluster budget; a long-lived session, opened with none, waits for its close.
            // Each entry must hold the pairing's Sealing Key, so a Server that moved to another Cluster is never used. A
            // pairing without a recorded key can't be told apart, and connects as before.
            const sealingPublicKey = access.sealingPublicKey ?? null;
            const options = sealingPublicKey === null ? { connections } : { connections, expect: { sealingPublicKey } };
            return yield* ployz.connect(options, { closeWithin }).pipe(
              Effect.timeoutOrElse({
                duration: ORGANIZATION_CONNECT_TIMEOUT,
                orElse: () => Effect.fail(new PloyzProviderError({
                  operation: "connect",
                  cause: new Error("Connecting to the organization's machines timed out"),
                })),
              }),
              clusterRead,
              // Forked outside the session scope so the check can close that scope.
              Effect.tap(() => watched ? Effect.forkIn(watchPairing(organizationId, session, cursor), parent) : Effect.void),
              Effect.tap((connected) => logForeignServers(organizationId, sealingPublicKey === null ? [] : connected.cluster()?.foreign ?? [])),
              Effect.map((connected): HubSession => session.closed ? noConnection : ({
                status: "connected",
                generation: access.generation,
                session: recordingRows(connected, (rows, touched) => record(organizationId, access.generation, rows, undefined, touched)),
                observe: (ops, fold, live) => {
                  const touched = touchedRecordKinds(ops);
                  if (touched.length === 0) return;
                  const { machines, volumes, incomplete } = fold.view();
                  record(organizationId, access.generation, { machines, volumes, incomplete }, live, touched);
                },
              })),
              // Out of Cluster time fails the open, so its plan refuses instead of reading on as if unpaired.
              Effect.catch((error) => error instanceof ClusterOutOfTime ? Effect.fail(error) : Effect.succeed(session.closed ? noConnection : ({
                status: "unreachable",
                generation: access.generation,
                error,
              } satisfies HubSession))),
            );
          }).pipe(
            Effect.provideService(Scope.Scope, scope),
            Effect.raceFirst(Deferred.await(cancelled).pipe(Effect.as(noConnection))),
            Effect.onError(() => Scope.close(scope, Exit.void)),
          );
      });
      const toClient = (opened: HubSession): ScopedRuntimeClientSession => {
        switch (opened.status) {
          case "connected": return { status: "connected", connected: opened.session };
          case "unreachable": return { status: "unreachable", error: opened.error };
          case "no_connection": return opened;
        }
      };
      const hubs = yield* makeRuntimeHubs({ open: (organizationId) => openSession(organizationId, undefined, Effect.void), fold: ployz.rows, hook });
      type Shared = { users: number; readonly generation: string | null; readonly scope: Scope.Closeable; readonly opened: Deferred.Deferred<ScopedRuntimeClientSession, Error> };
      const shared = new Map<string, Shared>();
      const closeWithinOwnBudget = <A, E, R>(close: Effect.Effect<A, E, R>) => clusterRead(close).pipe(withClusterBudget(SESSION_CLOSE_CLUSTER_MS));
      const outsideCallers = <A, E>(effect: Effect.Effect<A, E>) => effect.pipe(
        Effect.provideService(ClusterBudget, null),
        Effect.updateContext((_: Context.Context<never>) => layerContext),
      );
      const unshare = (organizationId: string, held: Shared) => Effect.sync(() => {
        if (shared.get(organizationId) === held) shared.delete(organizationId);
      });
      // The session is opened outside every caller's scope and Cluster budget, so one caller giving up doesn't end it
      // for the others; each waits for it within its own budget. A session that didn't connect, closed, or went
      // unanswered is left to its callers, and the next caller opens another, as it does once the pairing changed.
      const share = Effect.fn("OrganizationRuntime.share")(function* (organizationId: string) {
        const loaded = yield* load(organizationId);
        const generation = loaded.access.kind === "ready" ? loaded.access.generation : null;
        const opening: Shared = { users: 0, generation, scope: yield* Scope.fork(layerScope), opened: yield* Deferred.make<ScopedRuntimeClientSession, Error>() };
        // Electing, starting the dial and taking the lease happen without interruption, so no entry is left whose dial
        // never starts or whose lease is never let go.
        const using = yield* Effect.uninterruptible(Effect.gen(function* () {
          let held = shared.get(organizationId);
          // A session of another pairing is left to its holders; this caller opens one of its own.
          if (held !== undefined && held.generation !== generation) {
            shared.delete(organizationId);
            held = undefined;
          }
          if (held === undefined) {
            shared.set(organizationId, opening);
            held = opening;
            held.users += 1;
            yield* openSession(organizationId, undefined, unshare(organizationId, opening), Effect.succeed(loaded), { closeWithin: closeWithinOwnBudget }).pipe(
              Effect.map(toClient),
              Effect.provideService(Scope.Scope, opening.scope),
              outsideCallers,
              Effect.onExit((exit) => Exit.isSuccess(exit) && exit.value.status === "connected" ? Effect.void : unshare(organizationId, opening)),
              Effect.exit,
              Effect.flatMap((exit) => Deferred.done(opening.opened, exit)),
              Effect.forkIn(layerScope),
            );
          } else {
            // Leased in the same step that found it, so a last release meanwhile can't close it under this caller.
            held.users += 1;
            yield* Scope.close(opening.scope, Exit.void);
          }
          const leased = held;
          yield* Effect.addFinalizer(() => Effect.suspend(() => {
            leased.users -= 1;
            if (leased.users > 0) return Effect.void;
            if (shared.get(organizationId) === leased) shared.delete(organizationId);
            return Scope.close(leased.scope, Exit.void);
          }));
          return leased;
        }));
        const opened = yield* clusterRead(Deferred.await(using.opened));
        if (opened.status !== "connected") return opened;
        // A read that didn't come back, or a Register whose reply didn't, ends the session for later callers, a caller's
        // timeout included; a Register the entry refused, as a join awaiting approval is, doesn't.
        const ending = <A>(call: Effect.Effect<A, PloyzProviderError>, refused: (error: PloyzProviderError) => boolean) =>
          call.pipe(Effect.onExit((exit) => {
            if (Exit.isSuccess(exit)) return Effect.void;
            const error = Cause.findError(exit.cause);
            return Result.isSuccess(error) && !Cause.hasInterrupts(exit.cause) && refused(error.success) ? Effect.void : unshare(organizationId, using);
          }));
        const { connected } = opened;
        const answering: PloyzSession = {
          ...connected,
          observeEnrollment: () => ending(connected.observeEnrollment(), () => false),
          register: (assignment) => ending(connected.register(assignment), (error) => refusedRegister(error.cause)),
        };
        return { status: "connected" as const, connected: answering };
      });
      const pinnedTo = (cohort: Cohort) => (loaded: Loaded): Loaded => {
        if (cohort.removed) return { ...loaded, access: { kind: "missing" } };
        const { access } = loaded;
        return access.kind === "ready" && samePairing(cohort.witnessed, { generation: access.generation, sealingPublicKey: access.sealingPublicKey ?? null })
          ? loaded
          : { ...loaded, access: { kind: "ready", generation: cohort.witnessed.generation, connections: [] } };
      };
      const stillPaired = (organizationId: string, cohort: Cohort) => Effect.gen(function* () {
        const now = yield* witness(organizationId).pipe(finishedAloneWithin(PAIRING_RECHECK_TIMEOUT));
        if (cohort.removed) return "unpaired" as const;
        if (Option.isNone(now)) return "unreachable" as const;
        if (now.value === null) return "unpaired" as const;
        return samePairing(cohort.witnessed, now.value) ? "paired" as const : "unreachable" as const;
      });
      const lead = (organizationId: string, cohort: Cohort) => Effect.gen(function* () {
        const loading = Effect.uninterruptible(load(organizationId)).pipe(
          Effect.map(pinnedTo(cohort)),
          Effect.ensuring(Deferred.succeed(cohort.clusterClockStarts, undefined)),
        );
        const folded = yield* Effect.scoped(Effect.gen(function* () {
          const opened = yield* openSession(organizationId, undefined, Effect.void, loading, { closeWithin: closeWithinOwnBudget, watchPairing: false });
          if (opened.status === "no_connection") return { kind: "unpaired" } as const;
          if (opened.status === "unreachable") return { kind: "unreachable" } as const;
          cohort.joinable = false;
          return { kind: "rows", view: yield* opened.session.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS) } as const;
        }).pipe(Effect.ensuring(Deferred.succeed(cohort.clusterClockStops, undefined))));
        if (folded.kind !== "rows") return folded;
        const pairing = yield* stillPaired(organizationId, cohort);
        return pairing === "paired" ? folded : { kind: pairing } as const;
      }).pipe(
        Effect.onExit((exit) => Effect.sync(() => { cohort.joinable = false; }).pipe(
          Effect.andThen(Deferred.done(cohort.read, exit)),
          Effect.andThen(Deferred.succeed(cohort.clusterClockStarts, undefined)),
          Effect.andThen(Deferred.succeed(cohort.clusterClockStops, undefined)),
        )),
        outsideCallers,
        Effect.interruptible,
        Effect.ignore,
      );
      const join = (organizationId: string, witnessed: Witnessed) => Effect.gen(function* () {
        const live = cohorts.get(organizationId) ?? new Set<Cohort>();
        cohorts.set(organizationId, live);
        for (const open of live) {
          if (!open.joinable) continue;
          if (samePairing(open.witnessed, witnessed)) {
            open.leases += 1;
            return open;
          }
          open.joinable = false;
        }
        const cohort: Cohort = { witnessed, joinable: true, removed: false, leases: 1, clusterClockStarts: Deferred.makeUnsafe(), clusterClockStops: Deferred.makeUnsafe(), read: Deferred.makeUnsafe() };
        live.add(cohort);
        cohort.leader = yield* Effect.forkIn(lead(organizationId, cohort), layerScope);
        return cohort;
      });
      const leave = (organizationId: string, cohort: Cohort) => Effect.sync(() => {
        cohort.leases -= 1;
        if (cohort.leases > 0) return;
        cohort.joinable = false;
        const live = cohorts.get(organizationId);
        live?.delete(cohort);
        if (live?.size === 0 && cohorts.get(organizationId) === live) cohorts.delete(organizationId);
        cohort.leader?.interruptUnsafe();
      });
      const rows = Effect.fn("OrganizationRuntime.rows")(function* (organizationId: string) {
        // Uninterruptible like `load`: interrupting a pooled query can cancel a later statement on its connection.
        const witnessed = yield* Effect.uninterruptible(witness(organizationId));
        if (witnessed === null) return { kind: "unpaired" } satisfies RuntimeRowsRead;
        const cohort = yield* Effect.acquireRelease(join(organizationId, witnessed), (cohort) => leave(organizationId, cohort));
        yield* Deferred.await(cohort.clusterClockStarts);
        yield* clusterRead(Deferred.await(cohort.clusterClockStops));
        return yield* Deferred.await(cohort.read);
      }, Effect.scoped);
      return {
        cancel,
        rows,
        open: (organizationId: string, entry?: RuntimeEntry, options?: RuntimeOpen) =>
          options?.shared === true && entry === undefined ? share(organizationId) : openSession(organizationId, entry, Effect.void).pipe(Effect.map(toClient)),
        attach: hubs.attach,
      } satisfies OrganizationRuntimeService;
    }),
  );
}

/** The Organization Runtime keeping what each of `records` keeps from its folds' Machine rows, its hubs calling `hook`. */
export const makeOrganizationRuntimeLive = <R>(records: Effect.Effect<{ readonly records: readonly RuntimeRecord[]; readonly hook: RuntimeHubHook }, never, R>) => Layer.unwrap(
  Effect.gen(function* () {
    const database = yield* Database;
    const encryption = yield* SecretEncryption;
    const kept = yield* records;
    return makeOrganizationRuntimeLayer((organizationId) =>
      loadOrganizationConnections(organizationId).pipe(
        Effect.provideService(Database, database),
        Effect.provideService(SecretEncryption, encryption),
      ),
      {
        current: currentChangeCursor().pipe(Effect.provideService(Database, database)),
        changedSince: (organizationId, since) => readChangeWindow({
          organizationId, since, sourceTables: ["organization_pairing"],
        }).pipe(
          Effect.map((window) => ({ cursor: window.cursor, changed: window.kind === "full" || window.sourceTables.length > 0 })),
          Effect.provideService(Database, database),
        ),
      },
      kept.records,
      kept.hook,
      (organizationId) => witnessPairing(organizationId).pipe(
        Effect.provideService(Database, database),
        Effect.provideService(SecretEncryption, encryption),
      ),
    );
  }),
);

/**
 * The Organization's Cluster's runtime rows, for an operation that refuses without them: null when no Cluster is
 * paired. Only the connect phase and the rows are bounded, each by its own ceiling. `settle` folds on to later rows,
 * as `foldRuntimeRows` says.
 */
export const operationRuntimeRows = Effect.fn("OrganizationRuntime.operationRows")(function* (
  organizationId: string, entry?: RuntimeEntry, settle?: Settle,
) {
  const session = yield* (yield* OrganizationRuntime).open(organizationId, entry);
  if (session.status !== "connected") return null;
  return yield* session.connected.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS, settle).pipe(clusterRead);
}, Effect.scoped);

/**
 * The Organization's Cluster's runtime rows from a read overlapping callers share: null when none is paired, it didn't
 * connect, its pairing changed during the read, or the pairing couldn't be rechecked in time.
 */
export const sharedRuntimeRows = Effect.fn("OrganizationRuntime.sharedRows")(function* (organizationId: string) {
  const read = yield* (yield* OrganizationRuntime).rows(organizationId);
  return read.kind === "rows" ? read.view : null;
});

/**
 * The Organization's Cluster's runtime rows, for a read that looks once: null when no Cluster is paired. Fails when
 * the Cluster doesn't answer within 5 seconds of Cluster time, so a slow one never holds up what asked.
 */
export const firstRuntimeRows = Effect.fn("OrganizationRuntime.firstRows")(function* (organizationId: string) {
  return yield* sharedRuntimeRows(organizationId);
}, withClusterBudget(LOOK_ONCE_CLUSTER_MS));

/** `firstRuntimeRows` through only the Servers `entry` allows, on a session of its own. */
export const firstRuntimeRowsThrough = Effect.fn("OrganizationRuntime.firstRowsThrough")(function* (organizationId: string, entry: RuntimeEntry) {
  return yield* operationRuntimeRows(organizationId, entry);
}, withClusterBudget(LOOK_ONCE_CLUSTER_MS));
