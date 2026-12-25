import { assert, it } from "@effect/vitest";
import type { NodePgDatabase } from "drizzle-orm/node-postgres";
import { Context, Effect, Exit, Fiber, Layer, Scope, Stream } from "effect";
import * as TestClock from "effect/testing/TestClock";
import { OrganizationChanges, OrganizationChangesLive } from "#/collections/change-log/org-changes.server";
import { asTestDouble } from "#/lib/test-double";
import { DedicatedConnection } from "#/server/database.server";

const ACME = "00000000-0000-4000-8000-0000000000a1";
const watched = { organizationId: ACME, since: "10" };

/** A Postgres whose connections count as `held` until given up. While `silent`, it accepts them and answers no read. */
const makePostgres = Effect.gen(function* () {
  const postgres = { silent: false, held: 0, mostHeld: 0 };
  const answer = { rows: [{ cursor: "20", existing: [ACME], changes: [{ organizationId: ACME, sourceTable: "organization", xid: "15" }] }] };
  const connection = asTestDouble<NodePgDatabase>()({
    execute: () => postgres.silent ? new Promise<never>(() => {}) : Promise.resolve(answer),
  });
  const open = Effect.acquireRelease(
    Effect.sync(() => {
      postgres.held += 1;
      postgres.mostHeld = Math.max(postgres.mostHeld, postgres.held);
      return connection;
    }),
    () => Effect.sync(() => { postgres.held -= 1; }),
  );
  const scope = yield* Scope.make();
  const services = yield* Layer.buildWithScope(OrganizationChangesLive, scope).pipe(Effect.provideService(DedicatedConnection, { open }));
  const { watch } = Context.get(services, OrganizationChanges);
  return { postgres, watch, shutDown: Scope.close(scope, Exit.void) };
});

it.effect("holds one connection however long Postgres is silent, and names the change once it answers", () => Effect.gen(function* () {
  const { postgres, watch, shutDown } = yield* makePostgres;
  postgres.silent = true;
  const heard = yield* Effect.forkChild(watch(watched).pipe(Stream.take(1), Stream.runCollect));
  yield* TestClock.adjust("10 minutes");
  assert.strictEqual(postgres.mostHeld, 1);

  postgres.silent = false;
  yield* TestClock.adjust("10 minutes");
  assert.deepStrictEqual(yield* Fiber.join(heard), [["organization"]]);
  yield* shutDown;
}));

it.effect("shuts down during a read that never answers, and ends streams open then and opened after", () => Effect.gen(function* () {
  const { postgres, watch, shutDown } = yield* makePostgres;
  postgres.silent = true;
  const open = yield* Effect.forkChild(Stream.runCollect(watch(watched)));
  yield* TestClock.adjust("5 seconds");
  assert.strictEqual(postgres.held, 1);
  yield* shutDown;

  assert.strictEqual(postgres.held, 0);
  assert.deepStrictEqual(yield* Fiber.join(open), []);
  assert.deepStrictEqual(yield* Stream.runCollect(watch(watched)), []);
}));
