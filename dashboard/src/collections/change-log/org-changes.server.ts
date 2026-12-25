import "@tanstack/react-start/server-only";
import type { NodePgDatabase } from "drizzle-orm/node-postgres";
import { Array as Arr, Context, Effect, FiberSet, Latch, Layer, Option, Stream } from "effect";
import type { ChangeSource } from "#/collections/change-log/change-log.sources";
import { readLatestChanges } from "#/collections/change-log/change-log.server";
import { DedicatedConnection } from "#/server/database.server";

const POLL_INTERVAL = "250 millis";
const CONNECT_TIMEOUT = "10 seconds";
/** How long a read may go unanswered. It doubles after each failed read, so a scan that is only slow finishes in the end. */
const READ_TIMEOUT_MS = 10_000;
const MAX_READ_TIMEOUT_MS = 300_000;

/** How long the poll waits before it connects again after `failures` in a row: doubling from the poll interval, up to 5 s. */
const retryMs = (failures: number) => Math.min(250 * 2 ** failures, 5_000);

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
  let polling = false;
  let failures = 0;
  let readTimeoutMs = READ_TIMEOUT_MS;

  const end = (watcher: Watcher) => {
    watchers.delete(watcher);
    watcher.ended = true;
    watcher.ready.openUnsafe();
  };

  /**
   * Answers only the streams open before the read starts: it may predate the cursor and Organization of one that joins
   * during it. A read that fails moves no cursor, so the next one covers it.
   */
  const tick = Effect.fnUntraced(function* (connection: NodePgDatabase) {
    const watching = [...watchers];
    const [first] = watching;
    if (first === undefined) return;
    const read = yield* readLatestChanges(connection, {
      organizationIds: [...new Set(watching.map((watcher) => watcher.organizationId))],
      since: watching.reduce((oldest, { cursor }) => (cursor < oldest ? cursor : oldest), first.cursor),
    }).pipe(
      Effect.timeout(readTimeoutMs),
      Effect.tapError(() => Effect.sync(() => { readTimeoutMs = Math.min(readTimeoutMs * 2, MAX_READ_TIMEOUT_MS); })),
    );
    failures = 0;
    readTimeoutMs = READ_TIMEOUT_MS;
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
  const follow = Effect.gen(function* () {
    const connection = yield* open.pipe(Effect.timeout(CONNECT_TIMEOUT));
    while (watchers.size > 0) {
      yield* Effect.sleep(POLL_INTERVAL);
      yield* tick(connection);
    }
  }).pipe(Effect.scoped);

  const poll = Effect.gen(function* () {
    while (watchers.size > 0) {
      yield* follow.pipe(Effect.catchCause((cause) => Effect.logError("Organization change log read failed.", cause).pipe(
        Effect.andThen(Effect.sleep(retryMs(failures++))),
      )));
    }
  });

  /** Once the poll stops, a stream still open ends and reconnects. After shutdown the poll stops before it starts. */
  const start = () => {
    polling = true;
    run(poll).addObserver(() => {
      polling = false;
      watchers.forEach(end);
    });
  };

  const join = (organizationId: string, since: string) => Effect.sync(() => {
    const watcher: Watcher = { organizationId, cursor: BigInt(since), changed: new Set(), ended: false, ready: Latch.makeUnsafe() };
    watchers.add(watcher);
    if (!polling) start();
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
      Effect.acquireRelease(join(organizationId, since), (watcher) => Effect.sync(() => watchers.delete(watcher))).pipe(
        Effect.map((watcher) => Stream.paginate(null, () => take(watcher))),
      ),
    ),
  });
});

export const OrganizationChangesLive = Layer.effect(OrganizationChanges, makeOrganizationChanges);
