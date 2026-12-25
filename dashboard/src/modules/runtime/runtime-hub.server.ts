import "@tanstack/react-start/server-only";
import type { MachinesView, RuntimeChange } from "@ployz/sdk";
import { Effect, Exit, Option, Schema, Scope } from "effect";
import type { ObserveRows, PloyzProviderError, PloyzSession, RuntimeRowsFold } from "#/modules/runtime/ployz.server";
import { followChanges, lacksClusterKey, predatesSealing, speaksOlderProtocol } from "#/modules/runtime/ployz.server";
import { applyBrowserOps, rowOpsForBrowser } from "#/modules/runtime/runtime-row-projection";
import type { RuntimeHubStatus, RuntimeRow, RuntimeRowOp, UnreachableReason } from "#/modules/runtime/runtime.collection";

/** The capability an entry lists to serve runtime rows. */
export const RUNTIME_CHANGES_CAPABILITY = "ployz.runtime.changes.v1";

/** How long a hub waits before it opens its stream again: doubling from a second, up to half a minute. */
export const hubRetryMs = (attempt: number) => Math.min(1_000 * 2 ** attempt, 30_000);

/** One tab's view of a hub. A hub that closes, as on a pairing change, calls `close`: the tab reconnects to the next. */
export type RuntimeTap = {
  readonly status: (status: RuntimeHubStatus) => void;
  /** Every row the hub holds. The tab replaces its rows with them. */
  readonly snapshot: (rows: readonly RuntimeRow[], at: string | null) => void;
  readonly rows: (ops: readonly RuntimeRowOp[], at: string | null) => void;
  readonly close: () => void;
};

/** What a hook sees after each message that changed the rows, and at each ready: the browser's rows after `ops`, and `ops`. */
export type RuntimeHubHook = (organizationId: string) => (rows: ReadonlyMap<string, RuntimeRow>, ops: readonly RuntimeRowOp[]) => void;

/** One open of the Organization's session, as a hub reads it. `generation` is the pairing it opened under. */
export type HubSession =
  | {
      readonly status: "connected";
      readonly generation: string;
      readonly session: PloyzSession;
      /** A fold whose Machine rows changed hands its rows to the records here. */
      readonly observe: ObserveRows;
    }
  | { readonly status: "no_connection" }
  | { readonly status: "unreachable"; readonly generation: string; readonly error: PloyzProviderError | null };

type HubDeps = {
  readonly open: (organizationId: string) => Effect.Effect<HubSession, Error, Scope.Scope>;
  readonly fold: () => RuntimeRowsFold;
  readonly hook: RuntimeHubHook;
  readonly retryMs?: (attempt: number) => number;
};

/** Why Cloud can't watch the Cluster. A predated Server's refusal also reads as lacking the key, so it is checked first. */
export function unreachableReason(error: PloyzProviderError | null): UnreachableReason {
  if (error === null) return "cluster_unreachable";
  if (speaksOlderProtocol(error)) return "older_relay";
  if (predatesSealing(error)) return "predates_sealing";
  if (lacksClusterKey(error)) return "awaits_key";
  return "cluster_unreachable";
}

const LacksChanges = Schema.Struct({
  code: Schema.Literal("unsupported"),
  details: Schema.Struct({ capability: Schema.Literal(RUNTIME_CHANGES_CAPABILITY) }),
});

/** Whether a stream failed because its entry's Ployz lacks the runtime rows route. */
const lacksChanges = (cause: unknown) => {
  const failure = Schema.decodeUnknownOption(Schema.Struct({ cause: Schema.Unknown }))(cause);
  return Schema.is(LacksChanges)(cause) || (Option.isSome(failure) && Schema.is(LacksChanges)(failure.value.cause));
};

type Tapped = { readonly tap: RuntimeTap; snapshotted: boolean };

/**
 * Cloud's hubs: one per Organization and pairing generation, opened by its first tab and closed by its last. Each holds
 * one session, one changes stream and one fold, sends each message's ops to every tab and its hook, and hands
 * Machine row changes to the records. When its stream drops, it keeps its rows, says `reconnecting` and reopens with
 * backoff; the fold's diff at the next ready is all the tabs get. A pairing change closes it.
 */
export const makeRuntimeHubs = Effect.fnUntraced(function* (deps: HubDeps) {
  const layerScope = yield* Effect.scope;
  const retryMs = deps.retryMs ?? hubRetryMs;
  type Hub = {
    readonly organizationId: string;
    readonly taps: Set<Tapped>;
    readonly rows: Map<string, RuntimeRow>;
    readonly scope: Scope.Closeable;
    readonly hook: ReturnType<RuntimeHubHook>;
    generation: string | null | undefined;
    status: RuntimeHubStatus;
    /** Whether `rows` are the Cluster's, which a tab may be shown: not before the first ready, nor after a status that clears them. */
    shown: boolean;
    at: string | null;
    closed: boolean;
  };
  const hubs = new Map<string, Hub>();

  const setStatus = (hub: Hub, status: RuntimeHubStatus) => {
    if (JSON.stringify(hub.status) === JSON.stringify(status)) return;
    hub.status = status;
    if (status.status === "no_connection" || status.status === "unreachable" || status.status === "needs_upgrade") {
      hub.shown = false;
      for (const tapped of hub.taps) tapped.snapshotted = false;
    }
    for (const { tap } of hub.taps) tap.status(status);
  };
  const snapshotTo = (hub: Hub, tapped: Tapped) => {
    tapped.snapshotted = true;
    tapped.tap.snapshot([...hub.rows.values()], hub.at);
  };
  const close = (hub: Hub) => Effect.suspend(() => {
    if (hub.closed) return Effect.void;
    hub.closed = true;
    if (hubs.get(hub.organizationId) === hub) hubs.delete(hub.organizationId);
    // A tab never ends silently: it hears the hub is gone, then reconnects to the next.
    for (const { tap } of hub.taps) {
      tap.status({ status: "reconnecting" });
      tap.close();
    }
    hub.taps.clear();
    return Scope.close(hub.scope, Exit.void);
  });

  /** One stream, from open to its end. Ends with whether the hub closes, and whether the stream reached ready. */
  const stream = (hub: Hub, fold: RuntimeRowsFold) => Effect.gen(function* () {
    const opened: HubSession = yield* deps.open(hub.organizationId).pipe(
      Effect.catch((error: Error) => Effect.logWarning("The runtime hub couldn't open its session.", error).pipe(
        Effect.as({ status: "unreachable", generation: hub.generation ?? "", error: null } as const),
      )),
    );
    const generation = opened.status === "no_connection" ? null : opened.generation;
    if (hub.generation === undefined) hub.generation = generation;
    else if (hub.generation !== generation) return { close: true, ready: false };
    if (opened.status === "no_connection") {
      setStatus(hub, { status: "no_connection" });
      return { close: false, ready: false };
    }
    if (opened.status === "unreachable") {
      setStatus(hub, { status: "unreachable", reason: unreachableReason(opened.error) });
      return { close: false, ready: false };
    }
    const controller = yield* Effect.acquireRelease(Effect.sync(() => new AbortController()), (controller) => Effect.sync(() => controller.abort()));
    const changes = yield* opened.session.changes({ signal: controller.signal });
    // When the stream's newest change was applied; the tabs see it once the stream is ready.
    let at: string | null = null;
    let reached = false;
    const apply = (change: RuntimeChange) => {
      const ops = fold.apply(change);
      if (change.t === "rows") at = change.at;
      if (change.t === "ready") reached = true;
      if (reached && at !== null) hub.at = at;
      // Read at most once a message: each read copies every Machine row out of the SDK on the web process's one thread.
      let read: MachinesView | undefined;
      const machines = () => read ??= fold.machines();
      if (ops.length > 0) opened.observe(ops, machines, () => !hub.closed && hub.status.status === "live");
      const browser = rowOpsForBrowser(ops, machines);
      applyBrowserOps(hub.rows, browser);
      if (browser.length > 0 || change.t === "ready") hub.hook(hub.rows, browser);
      if (change.t === "ready") {
        hub.shown = true;
        for (const tapped of hub.taps) {
          if (!tapped.snapshotted) snapshotTo(hub, tapped);
          else if (browser.length > 0) tapped.tap.rows(browser, hub.at);
        }
        setStatus(hub, { status: "live" });
        return;
      }
      if (reached && browser.length > 0) for (const tapped of hub.taps) if (tapped.snapshotted) tapped.tap.rows(browser, hub.at);
    };
    const ended = yield* followChanges(changes, apply).pipe(Effect.match({ onSuccess: () => null, onFailure: (cause) => cause }));
    if (ended !== null && lacksChanges(ended)) setStatus(hub, { status: "needs_upgrade" });
    else {
      if (ended !== null) yield* Effect.logWarning("The runtime rows stream failed; reopening it.", ended);
      setStatus(hub, { status: hub.shown ? "reconnecting" : "connecting" });
    }
    return { close: false, ready: reached };
  }).pipe(Effect.scoped);

  const run = (hub: Hub) => Effect.gen(function* () {
    const fold = deps.fold();
    let attempt = 0;
    for (;;) {
      const outcome = yield* stream(hub, fold);
      // Closed from outside this fiber, since closing the hub's scope interrupts it.
      if (outcome.close) return yield* Effect.forkIn(close(hub), layerScope);
      attempt = outcome.ready ? 0 : attempt + 1;
      yield* Effect.sleep(retryMs(attempt));
    }
  });

  const open = (organizationId: string) => Effect.gen(function* () {
    const existing = hubs.get(organizationId);
    if (existing !== undefined) return existing;
    const scope = yield* Scope.fork(layerScope);
    const hub: Hub = {
      organizationId, taps: new Set(), rows: new Map(), scope, hook: deps.hook(organizationId),
      generation: undefined, status: { status: "connecting" }, shown: false, at: null, closed: false,
    };
    hubs.set(organizationId, hub);
    yield* Effect.forkIn(run(hub), scope);
    return hub;
  });

  return {
    /**
     * Attach a tab to the Organization's hub, opening it when none is: the tab gets the hub's status, and every row
     * once the hub has them. Closing the scope detaches it; the last to detach closes the hub.
     */
    attach: (organizationId: string, tap: RuntimeTap) => Effect.acquireRelease(
      Effect.gen(function* () {
        const hub = yield* open(organizationId);
        const tapped: Tapped = { tap, snapshotted: false };
        hub.taps.add(tapped);
        tap.status(hub.status);
        if (hub.shown) snapshotTo(hub, tapped);
        return { hub, tapped };
      }),
      ({ hub, tapped }) => Effect.suspend(() => {
        hub.taps.delete(tapped);
        return hub.taps.size === 0 ? close(hub) : Effect.void;
      }),
    ).pipe(Effect.asVoid),
  };
});

export type RuntimeHubs = Effect.Success<ReturnType<typeof makeRuntimeHubs>>;
