import "@tanstack/react-start/server-only";
import { Array as Arr, Cause, Context, Effect, type Fiber, FiberSet, Latch, Layer, Option, Stream } from "effect";
import type { ChangeSource } from "#/collections/change-log/change-log.sources";
import { readLatestChanges } from "#/collections/change-log/change-log.server";
import { DedicatedConnection, type DatabaseConnection } from "#/server/database.server";

const POLL_INTERVAL = "250 millis";
const CONNECT_TIMEOUT = "10 seconds";
/**
 * How long a read may go unanswered. It doubles only after a read that timed out on a connection that did open, so a scan
 * that is only slow finishes, and stays short enough that a read sent into a dead connection is soon given up. A read
 * that outlasts the last step ends its streams: they reconnect with new cursors, which leave far less to scan.
 */
const READ_TIMEOUT_MS = 10_000;
const MAX_READ_TIMEOUT_MS = 40_000;

/** How long the poll waits before it connects again after `failures` in a row: doubling from the poll interval, up to 5 s. */
const retryMs = (failures: number) => Math.min(250 * 2 ** failures, 5_000);

/** What one poll learned from its latest reads. A new poll starts afresh. */
interface Pace {
  failures: number;
  readTimeoutMs: number;
}

/** One open stream. `changed` merges what its client has not taken yet, so a slow client holds at most every source table. */
interface Watcher {
  readonly organizationId: string;
  cursor: bigint;
  readonly changed: Set<ChangeSource>;
  ended: boolean;
  /** Open while there is something to take: a change, or the end. */
  readonly ready: Latch.Latch;
}

export interface OrganizationChangesService {
  /**
   * Names an Organization's source tables that changed at or after `since`, a change log cursor. It ends once the
   * Organization is gone, so its client reconnects to whatever the slug names now, or the web instance shuts down. While
   * the log can't be read it stays open, and the first read that works names every change since.
   */
  readonly watch: (input: { organizationId: string; since: string }) => Stream.Stream<readonly ChangeSource[]>;
}

export class OrganizationChanges extends Context.Service<OrganizationChanges, OrganizationChangesService>()(
  "ployz/OrganizationChanges",
) {}

/**
 * One poll of the change log per web instance, however many streams are open. It runs only while one is, one read at a
 * time on one connection of its own, so a Postgres that stops answering costs requests none of theirs.
 */
const makeOrganizationChanges = Effect.gen(function* () {
  const watchers = new Set<Watcher>();
  const { open } = yield* DedicatedConnection;
  const run = yield* FiberSet.makeRuntime();
  let polling: Fiber.Fiber<void> | undefined;

  const end = (watcher: Watcher) => {
    watchers.delete(watcher);
    watcher.ended = true;
    watcher.ready.openUnsafe();
  };

  /**
   * Answers only the streams open before the read starts: it may predate the cursor and Organization of one that joins
   * during it. A read that fails moves no cursor, so the next one covers it.
   */
  const tick = Effect.fnUntraced(function* (connection: DatabaseConnection, pace: Pace) {
    const watching = [...watchers];
    const [first] = watching;
    if (first === undefined) return;
    const read = yield* readLatestChanges(connection, {
      organizationIds: [...new Set(watching.map((watcher) => watcher.organizationId))],
      since: watching.reduce((oldest, { cursor }) => (cursor < oldest ? cursor : oldest), first.cursor),
    }).pipe(
      Effect.timeout(pace.readTimeoutMs),
      Effect.tapError((error) => Effect.sync(() => {
        if (!Cause.isTimeoutError(error)) return;
        if (pace.readTimeoutMs >= MAX_READ_TIMEOUT_MS) watching.forEach(end);
        else pace.readTimeoutMs *= 2;
      })),
    );
    pace.failures = 0;
    pace.readTimeoutMs = READ_TIMEOUT_MS;
    const existing = new Set(read.existing);
    const changes = Arr.groupBy(read.changes, (change) => change.organizationId);
    const cursor = BigInt(read.cursor);
    for (const watcher of watching) {
      if (!existing.has(watcher.organizationId)) {
        end(watcher);
        continue;
      }
      for (const { sourceTable, xid } of changes[watcher.organizationId] ?? []) {
        if (BigInt(xid) >= watcher.cursor) watcher.changed.add(sourceTable);
      }
      watcher.cursor = cursor;
      if (watcher.changed.size > 0) watcher.ready.openUnsafe();
    }
  });

  /** Polls on one connection until no stream is open. Any failure gives the connection up. */
  const follow = Effect.fnUntraced(function* (pace: Pace) {
    const connection = yield* open.pipe(Effect.timeout(CONNECT_TIMEOUT));
    while (watchers.size > 0) {
      yield* Effect.sleep(POLL_INTERVAL);
      yield* tick(connection, pace);
    }
  }, Effect.scoped);

  const poll = Effect.gen(function* () {
    const pace: Pace = { failures: 0, readTimeoutMs: READ_TIMEOUT_MS };
    while (watchers.size > 0) {
      yield* follow(pace).pipe(Effect.catchCause((cause) => Effect.logError("Organization change log read failed.", cause).pipe(
        Effect.andThen(Effect.sleep(retryMs(pace.failures++))),
      )));
    }
  });

  /** Once the poll stops, a stream still open ends and reconnects. After shutdown the poll stops before it starts. */
  const start = () => {
    const fiber = run(poll);
    polling = fiber;
    fiber.addObserver(() => {
      if (polling !== fiber) return;
      polling = undefined;
      watchers.forEach(end);
    });
  };

  /** The last stream to leave stops the poll, whatever it waits for, so the next one never waits for that too. */
  const leave = (watcher: Watcher) => Effect.sync(() => {
    watchers.delete(watcher);
    if (watchers.size > 0) return;
    polling?.interruptUnsafe();
    polling = undefined;
  });

  const join = (organizationId: string, since: string) => Effect.sync(() => {
    const watcher: Watcher = { organizationId, cursor: BigInt(since), changed: new Set(), ended: false, ready: Latch.makeUnsafe() };
    watchers.add(watcher);
    if (polling === undefined) start();
    return watcher;
  });

  const take = (watcher: Watcher) => watcher.ready.await.pipe(Effect.map(() => {
    if (watcher.ended) return [[], Option.none()] as const;
    const changed = [...watcher.changed];
    watcher.changed.clear();
    watcher.ready.closeUnsafe();
    return [[changed], Option.some(null)] as const;
  }));

  return OrganizationChanges.of({
    watch: ({ organizationId, since }) => Stream.unwrap(
      Effect.acquireRelease(join(organizationId, since), leave).pipe(
        Effect.map((watcher) => Stream.paginate(null, () => take(watcher))),
      ),
    ),
  });
});

export const OrganizationChangesLive = Layer.effect(OrganizationChanges, makeOrganizationChanges);
