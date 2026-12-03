import { sql } from "drizzle-orm";
import { Data, Effect, Option, Semaphore } from "effect";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { LockLost, whileLocked } from "#/server/advisory-lock.server";
import { Database } from "#/server/database.server";
import { type PostgresTestHarness, startPostgresTestHarness } from "#/test/postgres";

class LockFailed extends Data.TaggedError("LockFailed") {}

const tryLock = Effect.gen(function* () {
  const [row] = yield* (yield* Database).drizzle.execute<{ held: boolean }>(sql`select pg_try_advisory_xact_lock(1949) as held`, "objects");
  return row?.held === true;
});

describe("whileLocked", () => {
  let harness: PostgresTestHarness;
  beforeAll(async () => { harness = await startPostgresTestHarness(); }, 60_000);
  afterAll(async () => { await harness?.stop(); });

  it("fails with the lock's error, so a caller can answer it, and never runs the body", async () => {
    let ran = false;
    const error = await harness.runEffect(
      whileLocked(Semaphore.makeUnsafe(1), Effect.fail(new LockFailed()), () => Effect.sync(() => { ran = true; })).pipe(Effect.flip),
    );
    expect(error).toBeInstanceOf(LockFailed);
    expect(ran).toBe(false);
  });

  it("tells its body the lock is lost once the holder's connection ends, though the body runs on", async () => {
    const outcome = await harness.runEffect(whileLocked(Semaphore.makeUnsafe(1), tryLock, (held) => Effect.gen(function* () {
      yield* held;
      const { drizzle } = yield* Database;
      yield* drizzle.execute(sql`select pg_terminate_backend(pid, 5000) from pg_locks
        where locktype = 'advisory' and granted and objid = 1949 and database = (select oid from pg_database where datname = current_database())`);
      const other = yield* whileLocked(Semaphore.makeUnsafe(1), tryLock, () => Effect.void);
      return { other: Option.isSome(other), held: yield* Effect.flip(held) };
    })));
    const { other, held } = Option.getOrThrow(outcome);
    expect(other).toBe(true);
    expect(held).toBeInstanceOf(LockLost);
  });
});
