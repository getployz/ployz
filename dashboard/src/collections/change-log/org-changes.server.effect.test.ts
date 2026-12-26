import { assert, it } from "@effect/vitest";
import { Context, Effect, Exit, Fiber, Layer, Scope, Stream } from "effect";
import * as TestClock from "effect/testing/TestClock";
import { OrganizationChanges, OrganizationChangesLive, type OrganizationChangesService } from "#/collections/change-log/org-changes.server";
import { asTestDouble } from "#/lib/test-double";
import { DatabaseQueryFailure, DedicatedConnection, type DatabaseConnection } from "#/server/database.server";

const ACME = "00000000-0000-4000-8000-0000000000a1";
const watched = { organizationId: ACME, since: "10" };

interface FakePostgres {
  state: "healthy" | "silent" | "refusing" | "slow";
  /** Connections open, and no read is answered. */
  stalled: boolean;
  opened: number;
  held: number;
  mostHeld: number;
}

/**
 * A Postgres whose connections count as `held` until given up. `silent` answers nothing ever, as when packets are
 * dropped, `refusing` fails at once, and `slow` answers each read after 15 seconds.
 */
const makePostgres = Effect.gen(function* () {
  const postgres: FakePostgres = { state: "healthy", stalled: false, opened: 0, held: 0, mostHeld: 0 };
  const rows = [{ cursor: "20", existing: [ACME], changes: [{ organizationId: ACME, sourceTable: "organization", xid: "15" }] }];
  const answers = Effect.succeed(asTestDouble<never[]>()(rows));
  const lost = new DatabaseQueryFailure({ cause: "connection lost" });
  const connection = asTestDouble<DatabaseConnection>()({
    execute: () => Effect.suspend(() => {
      if (postgres.stalled || postgres.state === "silent") return Effect.never;
      if (postgres.state === "refusing") return Effect.fail(lost);
      return postgres.state === "slow" ? Effect.delay(answers, "15 seconds") : answers;
    }),
  });
  const open = Effect.acquireRelease(
    Effect.sync(() => {
      postgres.opened += 1;
      postgres.held += 1;
      postgres.mostHeld = Math.max(postgres.mostHeld, postgres.held);
    }),
    () => Effect.sync(() => { postgres.held -= 1; }),
  ).pipe(Effect.andThen(Effect.suspend(() => postgres.state === "silent" ? Effect.never : Effect.succeed(connection))));
  const scope = yield* Scope.make();
  const services = yield* Layer.buildWithScope(OrganizationChangesLive, scope).pipe(Effect.provideService(DedicatedConnection, { open }));
  const { watch } = Context.get(services, OrganizationChanges);
  return { postgres, watch, shutDown: Scope.close(scope, Exit.void) };
});

const firstChange = (watch: OrganizationChangesService["watch"]) =>
  Effect.forkChild(watch(watched).pipe(Stream.take(1), Stream.runCollect));

it.effect("holds one connection however long Postgres is silent, and names the change within 16 seconds of its return", () => Effect.gen(function* () {
  const { postgres, watch, shutDown } = yield* makePostgres;
  const heard = yield* firstChange(watch);
  postgres.state = "silent";
  yield* TestClock.adjust("10 minutes");
  assert.strictEqual(postgres.mostHeld, 1);

  postgres.state = "healthy";
  yield* TestClock.adjust("16 seconds");
  assert.deepStrictEqual(heard.pollUnsafe(), Exit.succeed([["organization"]]));
  yield* shutDown;
}));

it.effect("gives up a dead connection within 36 seconds after a run of quick failures", () => Effect.gen(function* () {
  const { postgres, watch, shutDown } = yield* makePostgres;
  postgres.state = "refusing";
  const heard = yield* firstChange(watch);
  yield* TestClock.adjust("1 minute");
  postgres.stalled = true;
  yield* TestClock.adjust("6 seconds");
  postgres.stalled = false;
  postgres.state = "healthy";

  yield* TestClock.adjust("36 seconds");
  assert.deepStrictEqual(heard.pollUnsafe(), Exit.succeed([["organization"]]));
  yield* shutDown;
}));

it.effect("answers a new first tab at once, though the last tab left during a read that never answers", () => Effect.gen(function* () {
  const { postgres, watch, shutDown } = yield* makePostgres;
  postgres.stalled = true;
  const left = yield* firstChange(watch);
  yield* TestClock.adjust("35 seconds");
  yield* Fiber.interrupt(left);
  postgres.stalled = false;

  const heard = yield* firstChange(watch);
  yield* TestClock.adjust("1 second");
  assert.deepStrictEqual(heard.pollUnsafe(), Exit.succeed([["organization"]]));
  yield* shutDown;
}));

it.effect("names a change from a Postgres that takes 15 seconds a read, without dropping its connection", () => Effect.gen(function* () {
  const { postgres, watch, shutDown } = yield* makePostgres;
  postgres.state = "slow";
  const heard = yield* firstChange(watch);
  yield* TestClock.adjust("16 seconds");
  assert.deepStrictEqual(heard.pollUnsafe(), Exit.succeed([["organization"]]));
  assert.strictEqual(postgres.opened, 1);
  yield* shutDown;
}));

it.effect("keeps a stream open while reads stall for 10 minutes, and names the change within 36 seconds of the next answer", () => Effect.gen(function* () {
  const { postgres, watch, shutDown } = yield* makePostgres;
  postgres.stalled = true;
  const heard = yield* firstChange(watch);
  yield* TestClock.adjust("10 minutes");
  assert.isUndefined(heard.pollUnsafe());
  assert.strictEqual(postgres.mostHeld, 1);

  postgres.stalled = false;
  yield* TestClock.adjust("36 seconds");
  assert.deepStrictEqual(heard.pollUnsafe(), Exit.succeed([["organization"]]));
  yield* shutDown;
}));

it.effect("shuts down during a read that never answers, and ends streams open then and opened after", () => Effect.gen(function* () {
  const { postgres, watch, shutDown } = yield* makePostgres;
  postgres.stalled = true;
  const open = yield* Effect.forkChild(Stream.runCollect(watch(watched)));
  yield* TestClock.adjust("5 seconds");
  assert.strictEqual(postgres.held, 1);
  yield* shutDown;

  assert.strictEqual(postgres.held, 0);
  assert.deepStrictEqual(yield* Fiber.join(open), []);
  assert.deepStrictEqual(yield* Stream.runCollect(watch(watched)), []);
}));
