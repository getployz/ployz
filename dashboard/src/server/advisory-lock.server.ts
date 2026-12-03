import "@tanstack/react-start/server-only";
import { sql } from "drizzle-orm";
import type { EffectDrizzleQueryError } from "drizzle-orm/effect-core";
import { Data, Deferred, Effect, Exit, Fiber, Option, type Semaphore } from "effect";
import type { SqlError } from "effect/unstable/sql/SqlError";
import { Database, type DatabasePostCommitFailure } from "#/server/database.server";

export class LockLost extends Data.TaggedError("LockLost") {}

export type Held = Effect.Effect<void, LockLost | EffectDrizzleQueryError>;

/**
 * Runs `body` while a transaction of its own holds the advisory lock `lock` takes, so `body`'s queries stay outside that
 * transaction; none when `lock` answers that it is taken. The lock is transaction-scoped, so a dead process holds none,
 * and Postgres lets it go the moment the holder's connection ends, which the holder can't notice while it waits. `body`
 * can't be interrupted: work it stopped awaiting could still land after the lock goes. So it gets `held`, which fails
 * with `LockLost` once the holder's transaction is gone, to check before each step that must not overlap another
 * holder's. Each holder keeps a pooled connection while its `body` takes more, so `holders` bounds how many hold at once.
 */
export const whileLocked = <A, E, R, LE, LR>(
  holders: Semaphore.Semaphore,
  lock: Effect.Effect<boolean, LE, LR>,
  body: (held: Held) => Effect.Effect<A, E, R>,
) =>
  holders.withPermits(1)(Effect.gen(function* () {
    const database = yield* Database;
    const locked = yield* Deferred.make<Option.Option<{ pid: number; started: string }>, LE | SqlError | EffectDrizzleQueryError | DatabasePostCommitFailure>();
    const done = yield* Deferred.make<void>();
    const holder = yield* database.transaction(Effect.gen(function* () {
      if (!(yield* lock)) return yield* Deferred.succeed(locked, Option.none());
      const [self] = yield* (yield* Database).drizzle.execute<{ pid: number; started: string }>(
        sql`select pg_backend_pid() as pid, now()::text as started`, "objects");
      if (self === undefined) return yield* Effect.die("the lock's holder could not name its transaction");
      yield* Deferred.succeed(locked, Option.some(self));
      yield* Deferred.await(done);
    })).pipe(Effect.onError((cause) => Deferred.failCause(locked, cause)), Effect.forkChild);
    const owner = yield* Deferred.await(locked);
    if (Option.isNone(owner)) {
      yield* Fiber.await(holder);
      return Option.none<A>();
    }
    const held: Held = database.drizzle.execute<{ live: boolean }>(sql`
      select exists(select from pg_stat_activity where pid = ${owner.value.pid} and xact_start = ${owner.value.started}::timestamptz) as live`, "objects").pipe(
      Effect.flatMap(([row]) => row?.live === true ? Effect.void : Effect.fail(new LockLost())),
    );
    const release = Deferred.succeed(done, undefined).pipe(
      Effect.andThen(Fiber.await(holder)),
      Effect.flatMap((exit) => Exit.isFailure(exit) ? Effect.logWarning("an advisory lock's holder failed while its body ran", { cause: exit.cause }) : Effect.void),
    );
    return Option.some(yield* Effect.uninterruptible(body(held)).pipe(Effect.ensuring(release)));
  }));
