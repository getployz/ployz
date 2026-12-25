import "@tanstack/react-start/server-only";
import { Array as Arr, Context, Effect, Fiber, FiberSet, Latch, Layer, Option, Stream } from "effect";
import type { ChangeSource } from "#/collections/change-log/change-log.sources";
import { readLatestChanges } from "#/collections/change-log/change-log.server";
import type { Database } from "#/server/database.server";

const POLL_INTERVAL = "250 millis";
/** A read on a connection that went silent would otherwise hold back every stream until TCP gives up. */
const READ_TIMEOUT = "10 seconds";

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
   * Organization is gone or the log can't be read, so its client reconnects to whatever the slug names now.
   */
  readonly watch: (input: { organizationId: string; since: string }) => Stream.Stream<readonly ChangeSource[]>;
}

export class OrganizationChanges extends Context.Service<OrganizationChanges, OrganizationChangesService>()(
  "ployz/OrganizationChanges",
) {}

/** One poll of the change log per web instance, however many streams are open. It runs only while one is. */
const makeOrganizationChanges = Effect.gen(function* () {
  const watchers = new Set<Watcher>();
  const run = yield* FiberSet.makeRuntime<Database>();
  let polling = false;

  const end = (watcher: Watcher) => {
    watchers.delete(watcher);
    watcher.ended = true;
    watcher.ready.openUnsafe();
  };

  /**
   * Answers only the streams open before the read starts: it may predate the cursor and Organization of one that joins
   * during it. A read that times out moves no cursor, so the next one covers it. The read is detached, since interrupting
   * a pooled query later cancels whatever its connection runs next.
   */
  const tick = Effect.gen(function* () {
    const watching = [...watchers];
    const [first] = watching;
    if (first === undefined) return;
    const reading = yield* Effect.forkDetach(readLatestChanges({
      organizationIds: [...new Set(watching.map((watcher) => watcher.organizationId))],
      since: watching.reduce((oldest, { cursor }) => (cursor < oldest ? cursor : oldest), first.cursor),
    }));
    const read = yield* Fiber.join(reading).pipe(
      Effect.timeoutOption(READ_TIMEOUT),
      Effect.catchCause((cause) => Effect.logError("Organization change log read failed.", cause).pipe(Effect.as(null))),
    );
    if (read === null) return watching.forEach(end);
    if (Option.isNone(read)) return yield* Effect.logWarning("Organization change log read timed out.");
    const existing = new Set(read.value.existing);
    const changes = Arr.groupBy(read.value.changes, (change) => change.organizationId);
    const cursor = BigInt(read.value.cursor);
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

  /** Ends every stream still open when it stops, by shutdown, a defect or a stream joining just then: each reconnects. */
  const poll = Effect.gen(function* () {
    while (watchers.size > 0) {
      yield* Effect.sleep(POLL_INTERVAL);
      yield* tick;
    }
  }).pipe(Effect.ensuring(Effect.sync(() => {
    polling = false;
    watchers.forEach(end);
  })));

  const join = (organizationId: string, since: string) => Effect.sync(() => {
    const watcher: Watcher = { organizationId, cursor: BigInt(since), changed: new Set(), ended: false, ready: Latch.makeUnsafe() };
    watchers.add(watcher);
    if (!polling) {
      polling = true;
      run(poll);
    }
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
