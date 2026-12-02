import type { Client, Connection, EnrollmentAssignment, MachineId, Row, RuntimeChange, Sealing } from "@ployz/sdk";
import { assert, it } from "@effect/vitest";
import { Deferred, Effect, Exit, Fiber, Layer, Queue, Scope } from "effect";
import * as TestClock from "effect/testing/TestClock";
import { asTestDouble } from "#/lib/test-double";
import {
  ClusterOutOfTime,
  clusterRead,
  firstRuntimeRows,
  makeOrganizationRuntimeLayer,
  sharedRuntimeRows,
  makeRuntimeRecorder,
  ORGANIZATION_CONNECT_TIMEOUT,
  PAIRING_RECHECK_TIMEOUT,
  SESSION_CLOSE_CLUSTER_MS,
  PAIRING_CHANGE_POLL,
  PAIRING_CHECK_FAILURE_LIMIT,
  RECORD_REASK_CEILING_MS,
  RECORD_REASK_MS,
  OrganizationRuntime,
  type PairingWitness,
  type RuntimeRecord,
  withClusterBudget,
} from "#/modules/runtime/organization-runtime.server";
import { OrganizationChangeLogFailure } from "#/collections/change-log/change-log.server";
import { noPairingChanges } from "#/test/organization-runtime";
import { type ConnectionAborts, connectionAborts } from "#/test/connection-aborts";
import { makePloyzLayer, PloyzProviderError, RpcError } from "#/modules/runtime/ployz.server";
import { containerFixture, machineFixture, machineRowFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import type { RuntimeTap } from "#/modules/runtime/runtime-hub.server";
import { changesOf, fakeRuntimeRows } from "#/test/runtime-rows-fake";
import { namedMachines } from "#/modules/volume-run/volume-run.rows.server";

const connections: Connection[] = [
  { management: "ployz1:preferred" },
  { management: "ployz1:spare" },
];

/** The rows of a Cluster of one Machine, `machine-1`, named `name`, with its Sealing Key state `sealing`. */
const named = (name: string, sealing?: Sealing): Row[] => {
  const machine = machineFixture("machine-1", name);
  return [{ kind: "machine", row: machineRowFixture({ machine: { ...machine, runtime: { ...machine.runtime, sealing } } }) }];
};

const sealing = (kind: "awaits_recovery" | "held") => named("web-1", { kind, public_key: `${"A".repeat(43)}=` });

const nameOf = (rows: { readonly machines: readonly { readonly machine: { readonly name: string } }[] } | null) => rows?.machines[0]?.machine.name ?? "";

/** A runtime whose one Cluster serves `rows()` on each stream, then ends it, writing each fold's Machine rows with `records`. */
const streamingRecords = (rows: () => readonly Row[], records: readonly RuntimeRecord[]) =>
  makeOrganizationRuntimeLayer(() => Effect.succeed({ kind: "ready", generation: "current", connections }), noPairingChanges, records)
  .pipe(Layer.provide(makePloyzLayer({
    connect: async () => asTestDouble<Client>()({
      close: async () => {},
      runtime: { changes: () => changesOf("machine-1", [rows()]) },
    }),
    rows: fakeRuntimeRows,
  })));

const streamingRuntime = (rows: () => readonly Row[], write: RuntimeRecord["write"]) => streamingRecords(rows, [{ write }]);

/** A tab that hears nothing it is told. */
const quietTab: RuntimeTap = { status: () => {}, snapshot: () => {}, rows: () => {}, close: () => {} };

it.effect("passes ordered candidates to one SDK connection and finalizes the session", () =>
  Effect.gen(function* () {
    const dialed: unknown[] = [];
    let closed = 0;
    const ployz = makePloyzLayer({
      connect: async (options) => {
        assert.isTrue("connections" in options);
        if (!("connections" in options)) throw new Error("expected shared connector");
        dialed.push(options.connections);
        return asTestDouble<Client>()({
          close: async () => { closed += 1; },
        });
      },
    });
    const runtime = makeOrganizationRuntimeLayer(() =>
      Effect.succeed({ kind: "ready", generation: "grant-1", connections }),
      noPairingChanges,
    ).pipe(Layer.provide(ployz));

    yield* Effect.scoped(
      Effect.gen(function* () {
        const session = yield* (yield* OrganizationRuntime).open("org-1");
        assert.strictEqual(session.status, "connected");
        assert.deepStrictEqual(dialed, [connections]);
        assert.strictEqual(closed, 0);
      }),
    ).pipe(Effect.provide(runtime));
    assert.strictEqual(closed, 1);
  }),
);

it.effect("asks every entry to hold the pairing's Sealing Key, and still connects through one that does", () =>
  Effect.gen(function* () {
    const expected: unknown[] = [];
    const ployz = makePloyzLayer({
      connect: async (options) => {
        expected.push(options.expect);
        return asTestDouble<Client>()({
          close: async () => {},
          cluster: () => ({ verified: true, foreign: ["moved"] }),
        });
      },
    });
    const runtime = makeOrganizationRuntimeLayer(() =>
      Effect.succeed({ kind: "ready", generation: "grant-1", connections, sealingPublicKey: "pairing-key" }),
      noPairingChanges,
    ).pipe(Layer.provide(ployz));
    yield* Effect.scoped(Effect.gen(function* () {
      const session = yield* (yield* OrganizationRuntime).open("org-1");
      assert.strictEqual(session.status, "connected");
    })).pipe(Effect.provide(runtime));
    assert.deepStrictEqual(expected, [{ sealingPublicKey: "pairing-key" }]);
  }),
);

it.effect("connects as before while the pairing has no recorded Sealing Key", () =>
  Effect.gen(function* () {
    const expected: unknown[] = [];
    const ployz = makePloyzLayer({
      connect: async (options) => {
        expected.push(options.expect);
        return asTestDouble<Client>()({ close: async () => {} });
      },
    });
    const runtime = makeOrganizationRuntimeLayer(() =>
      Effect.succeed({ kind: "ready", generation: "grant-1", connections, sealingPublicKey: null }),
      noPairingChanges,
    ).pipe(Layer.provide(ployz));
    yield* Effect.scoped(Effect.gen(function* () {
      assert.strictEqual((yield* (yield* OrganizationRuntime).open("org-1")).status, "connected");
    })).pipe(Effect.provide(runtime));
    assert.deepStrictEqual(expected, [undefined]);
  }),
);

it.effect("keeps missing pairing distinct from empty candidates without dialing", () =>
  Effect.gen(function* () {
    let dialed = 0;
    const ployz = makePloyzLayer({
      connect: async () => {
        dialed += 1;
        throw new Error("must not dial");
      },
    });
    const missing = makeOrganizationRuntimeLayer(() =>
      Effect.succeed({ kind: "missing" }),
      noPairingChanges,
    ).pipe(Layer.provide(ployz));
    const unreachable = makeOrganizationRuntimeLayer(() =>
      Effect.succeed({ kind: "ready", generation: "grant-1", connections: [] }),
      noPairingChanges,
    ).pipe(Layer.provide(ployz));
    const open = Effect.scoped(
      Effect.flatMap(OrganizationRuntime, (runtime) => runtime.open("org-1")),
    );

    assert.deepStrictEqual(yield* open.pipe(Effect.provide(missing)), { status: "no_connection" });
    assert.deepStrictEqual(yield* open.pipe(Effect.provide(unreachable)), { status: "unreachable", error: null });
    assert.strictEqual(dialed, 0);
  }),
);

it.effect("reports a saved single candidate as unreachable when SDK negotiation fails", () =>
  Effect.gen(function* () {
    const failure = new Error("intended Machine identity mismatch");
    let dialed = 0;
    const runtime = makeOrganizationRuntimeLayer(() =>
      Effect.succeed({ kind: "ready", generation: "grant-1", connections: connections.slice(0, 1) }),
      noPairingChanges,
    ).pipe(Layer.provide(makePloyzLayer({
      connect: async () => { dialed += 1; throw failure; },
    })));
    const session = yield* Effect.scoped(
      Effect.flatMap(OrganizationRuntime, (runtime) => runtime.open("org-1")),
    ).pipe(Effect.provide(runtime));
    assert.strictEqual(session.status, "unreachable");
    if (session.status !== "unreachable") throw new Error("expected unreachable");
    assert.instanceOf(session.error, PloyzProviderError);
    assert.strictEqual(session.error?.cause, failure);
    assert.strictEqual(dialed, 1);
  }),
);


it.effect("cancels only sessions of the removed organization and pairing generation", () =>
  Effect.gen(function* () {
    let closed = 0;
    const runtime = makeOrganizationRuntimeLayer(() => Effect.succeed({
      kind: "ready", generation: "current", connections,
    }), noPairingChanges).pipe(Layer.provide(makePloyzLayer({
      connect: async () => asTestDouble<Client>()({ close: async () => { closed += 1; } }),
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      const service = yield* OrganizationRuntime;
      yield* service.open("org-1");
      yield* service.open("org-2");
      yield* service.cancel("org-1", "old");
      assert.strictEqual(closed, 0);
      yield* service.cancel("org-1", "current");
      assert.strictEqual(closed, 1);
      yield* service.cancel("org-1", "current");
      assert.strictEqual(closed, 1);
    })).pipe(Effect.provide(runtime));
    assert.strictEqual(closed, 2);
  }),
);

it.effect("removal during candidate load prevents dialing the removed generation", () =>
  Effect.gen(function* () {
    const loading = yield* Deferred.make<void>();
    const loaded = yield* Deferred.make<void>();
    let dialed = 0;
    const runtime = makeOrganizationRuntimeLayer(() => Effect.gen(function* () {
      yield* Deferred.succeed(loading, undefined);
      yield* Deferred.await(loaded);
      return { kind: "ready" as const, generation: "current", connections };
    }), noPairingChanges).pipe(Layer.provide(makePloyzLayer({
      connect: async () => { dialed += 1; throw new Error("must not dial"); },
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      const service = yield* OrganizationRuntime;
      const opening = yield* service.open("org-1").pipe(Effect.forkChild);
      yield* Deferred.await(loading);
      yield* service.cancel("org-1", "current");
      yield* Deferred.succeed(loaded, undefined);
      assert.deepStrictEqual(yield* Fiber.join(opening), { status: "no_connection" });
      assert.strictEqual(dialed, 0);
    })).pipe(Effect.provide(runtime));
  }),
);

it.effect("removal aborts an in-progress SDK connection", () =>
  Effect.gen(function* () {
    const dialing = yield* Deferred.make<void>();
    let aborted = false;
    const runtime = makeOrganizationRuntimeLayer(() => Effect.succeed({
      kind: "ready", generation: "current", connections,
    }), noPairingChanges).pipe(Layer.provide(makePloyzLayer({
      connect: (options) => new Promise<Client>((_resolve, reject) => {
        if (!("connections" in options)) throw new Error("expected shared connector");
        options.signal?.addEventListener("abort", () => {
          aborted = true;
          reject(new Error("aborted"));
        }, { once: true });
        Effect.runSync(Deferred.succeed(dialing, undefined));
      }),
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      const service = yield* OrganizationRuntime;
      const opening = yield* service.open("org-1").pipe(Effect.forkChild);
      yield* Deferred.await(dialing);
      yield* service.cancel("org-1", "current");
      assert.deepStrictEqual(yield* Fiber.join(opening), { status: "no_connection" });
      assert.isTrue(aborted);
    })).pipe(Effect.provide(runtime));
  }),
);

it.effect("a logged pairing change closes only sessions whose pairing was removed or replaced", () =>
  Effect.gen(function* () {
    const access = new Map<string, "current" | "replacement" | "missing">([["org-1", "current"], ["org-2", "current"]]);
    const changed = new Set<string>();
    const closed: string[] = [];
    let dialing = "";
    let reads = 0;
    const runtime = makeOrganizationRuntimeLayer((organizationId) => Effect.sync(() => {
      const state = access.get(organizationId);
      return state === "missing" || state === undefined
        ? { kind: "missing" as const }
        : { kind: "ready" as const, generation: state, connections };
    }), {
      current: Effect.succeed("0"),
      changedSince: (organizationId, since) => {
        reads += 1;
        const result = { cursor: `${Number(since) + 1}`, changed: changed.has(organizationId) };
        changed.delete(organizationId);
        return Effect.succeed(result);
      },
    }).pipe(Layer.provide(makePloyzLayer({
      connect: async () => {
        const organizationId = dialing;
        return asTestDouble<Client>()({ close: async () => { closed.push(organizationId); } });
      },
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      const service = yield* OrganizationRuntime;
      for (const organizationId of ["org-1", "org-2"]) {
        dialing = organizationId;
        assert.strictEqual((yield* service.open(organizationId)).status, "connected");
      }
      // An unrelated pairing write keeps the session; unlogged removals wait for the log.
      changed.add("org-1");
      access.set("org-2", "missing");
      yield* TestClock.adjust(PAIRING_CHANGE_POLL);
      assert.deepStrictEqual(closed, []);

      changed.add("org-2");
      access.set("org-1", "replacement");
      changed.add("org-1");
      yield* TestClock.adjust(PAIRING_CHANGE_POLL);
      assert.deepStrictEqual(closed.sort(), ["org-1", "org-2"]);
      // Closed sessions stop reading the log.
      const readsAtClose = reads;
      yield* TestClock.adjust(PAIRING_CHANGE_POLL);
      assert.strictEqual(reads, readsAtClose);
    })).pipe(Effect.provide(runtime));
  }),
);

it.effect("an unreadable change log closes the session only after consecutive failed checks", () =>
  Effect.gen(function* () {
    let unreadable = false;
    let closed = 0;
    const runtime = makeOrganizationRuntimeLayer(() => Effect.succeed({
      kind: "ready", generation: "current", connections,
    }), {
      current: Effect.succeed("0"),
      changedSince: (_organizationId, since) => unreadable
        ? Effect.fail(new OrganizationChangeLogFailure({ cause: "log unavailable" }))
        : Effect.succeed({ cursor: `${Number(since) + 1}`, changed: false }),
    }).pipe(Layer.provide(makePloyzLayer({
      connect: async () => asTestDouble<Client>()({ close: async () => { closed += 1; } }),
    })));
    const polls = (count: number) => Effect.repeat(TestClock.adjust(PAIRING_CHANGE_POLL), { times: count - 1 });
    yield* Effect.scoped(Effect.gen(function* () {
      assert.strictEqual((yield* (yield* OrganizationRuntime).open("org-1")).status, "connected");
      yield* polls(1);
      unreadable = true;
      yield* polls(PAIRING_CHECK_FAILURE_LIMIT - 1);
      assert.strictEqual(closed, 0, "a failure run shorter than the limit keeps the session");
      unreadable = false;
      yield* polls(1);
      unreadable = true;
      yield* polls(PAIRING_CHECK_FAILURE_LIMIT - 1);
      assert.strictEqual(closed, 0, "a readable check resets the failure run");
      yield* polls(1);
      assert.strictEqual(closed, 1, "the limit of consecutive failures closes the session");
    })).pipe(Effect.provide(runtime));
  }),
);

it.effect("a removal whose pairing load failed is still seen by the next check", () =>
  Effect.gen(function* () {
    let pairing: "current" | "unloadable" | "missing" = "current";
    let logged = false;
    let closed = 0;
    const runtime = makeOrganizationRuntimeLayer(() => {
      if (pairing === "unloadable") return Effect.fail(new Error("database unavailable"));
      return Effect.succeed(pairing === "missing" ? { kind: "missing" as const } : { kind: "ready" as const, generation: "current", connections });
    }, {
      current: Effect.succeed("0"),
      changedSince: (_organizationId, since) => Effect.succeed(logged
        ? { cursor: "removal", changed: since !== "removal" }
        : { cursor: since, changed: false }),
    }).pipe(Layer.provide(makePloyzLayer({
      connect: async () => asTestDouble<Client>()({ close: async () => { closed += 1; } }),
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      assert.strictEqual((yield* (yield* OrganizationRuntime).open("org-1")).status, "connected");
      yield* TestClock.adjust(PAIRING_CHANGE_POLL);
      logged = true;
      pairing = "unloadable";
      yield* TestClock.adjust(PAIRING_CHANGE_POLL);
      assert.strictEqual(closed, 0);
      pairing = "missing";
      yield* TestClock.adjust(PAIRING_CHANGE_POLL);
      assert.strictEqual(closed, 1);
    })).pipe(Effect.provide(runtime));
  }),
);

it.effect("a delayed removal during loading does not cancel a replacement pairing", () =>
  Effect.gen(function* () {
    const loading = yield* Deferred.make<void>();
    const loaded = yield* Deferred.make<void>();
    let closed = 0;
    const runtime = makeOrganizationRuntimeLayer(() => Effect.gen(function* () {
      yield* Deferred.succeed(loading, undefined);
      yield* Deferred.await(loaded);
      return { kind: "ready" as const, generation: "replacement", connections };
    }), noPairingChanges).pipe(Layer.provide(makePloyzLayer({
      connect: async () => asTestDouble<Client>()({ close: async () => { closed += 1; } }),
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      const service = yield* OrganizationRuntime;
      const opening = yield* service.open("org-1").pipe(Effect.forkChild);
      yield* Deferred.await(loading);
      yield* service.cancel("org-1", "old");
      yield* Deferred.succeed(loaded, undefined);
      assert.strictEqual((yield* Fiber.join(opening)).status, "connected");
      assert.strictEqual(closed, 0);
    })).pipe(Effect.provide(runtime));
    assert.strictEqual(closed, 1);
  }),
);

it.effect("dials only the requested saved Machine and refuses an unknown Machine", () =>
  Effect.gen(function* () {
    const intended = "00000000000000000000000000000001" as MachineId;
    const unknown = "00000000000000000000000000000002" as MachineId;
    const candidate = { management: "ployz1:intended", machine_id: intended };
    const dialed: unknown[] = [];
    const runtime = makeOrganizationRuntimeLayer(() => Effect.succeed({
      kind: "ready", generation: "current", connections: [...connections, candidate],
    }), noPairingChanges).pipe(Layer.provide(makePloyzLayer({
      connect: async (options) => {
        if (!("connections" in options)) throw new Error("expected shared connector");
        dialed.push(options.connections);
        return asTestDouble<Client>()({ close: async () => {} });
      },
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      const service = yield* OrganizationRuntime;
      assert.strictEqual((yield* service.open("org-1", { only: intended })).status, "connected");
      assert.deepStrictEqual(yield* service.open("org-1", { only: unknown }), { status: "no_connection" });
      assert.deepStrictEqual(dialed, [[candidate]]);
    })).pipe(Effect.provide(runtime));
  }),
);

it.effect("bounds the connect phase and reports a hung handshake as unreachable", () =>
  Effect.gen(function* () {
    const dialing = yield* Deferred.make<void>();
    let aborted = false;
    const runtime = makeOrganizationRuntimeLayer(() => Effect.succeed({
      kind: "ready", generation: "current", connections,
    }), noPairingChanges).pipe(Layer.provide(makePloyzLayer({
      connect: (options) => new Promise<Client>((_resolve, reject) => {
        options.signal?.addEventListener("abort", () => {
          aborted = true;
          reject(new Error("aborted"));
        }, { once: true });
        Effect.runSync(Deferred.succeed(dialing, undefined));
      }),
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      const service = yield* OrganizationRuntime;
      const opening = yield* service.open("org-1").pipe(Effect.forkChild);
      yield* Deferred.await(dialing);
      yield* TestClock.adjust(ORGANIZATION_CONNECT_TIMEOUT);
      const result = yield* Fiber.join(opening);
      assert.strictEqual(result.status, "unreachable");
      if (result.status === "unreachable") {
        assert.instanceOf(result.error, PloyzProviderError);
        assert.strictEqual(result.error?.operation, "connect");
      }
      assert.isTrue(aborted);
    })).pipe(Effect.provide(runtime));
  }),
);

it.effect("lets an in-flight pairing check finish when the caller's scope closes, so no query is cancelled", () =>
  Effect.gen(function* () {
    const started = yield* Deferred.make<void>();
    const release = yield* Deferred.make<void>();
    let interrupted = false;
    let finished = false;
    const runtime = makeOrganizationRuntimeLayer(() => Effect.succeed({
      kind: "ready", generation: "current", connections,
    }), {
      current: Effect.succeed("0"),
      changedSince: () => Effect.gen(function* () {
        yield* Deferred.succeed(started, undefined);
        yield* Deferred.await(release);
        finished = true;
        return { cursor: "1", changed: false };
      }).pipe(Effect.onInterrupt(() => Effect.sync(() => { interrupted = true; }))),
    }).pipe(Layer.provide(makePloyzLayer({
      connect: async () => asTestDouble<Client>()({ close: async () => {} }),
    })));
    yield* Effect.gen(function* () {
      const service = yield* OrganizationRuntime;
      const session = yield* Effect.scoped(Effect.gen(function* () {
        assert.strictEqual((yield* service.open("org-1")).status, "connected");
        yield* Deferred.await(started);
      })).pipe(Effect.forkChild);
      yield* Deferred.await(started);
      // Let the caller's scope start closing while the check is still waiting.
      yield* Effect.repeat(Effect.yieldNow, { times: 20 });
      assert.isFalse(interrupted);
      yield* Deferred.succeed(release, undefined);
      yield* Fiber.join(session);
      assert.isTrue(finished);
      assert.isFalse(interrupted);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("returns rows by the caller's deadline without waiting on their write, and the write still lands", () =>
  Effect.gen(function* () {
    const writing = yield* Deferred.make<void>();
    const landed = yield* Deferred.make<void>();
    const runtime = streamingRuntime(() => named("web-1"), () => Deferred.succeed(writing, undefined).pipe(
      // Longer than every deadline on the read.
      Effect.andThen(Effect.sleep("6 seconds")),
      Effect.andThen(Deferred.succeed(landed, undefined)),
      Effect.as("settled" as const),
    ));
    yield* Effect.gen(function* () {
      const read = yield* firstRuntimeRows("org-1").pipe(Effect.timeout("1 second"), Effect.forkChild);
      yield* Deferred.await(writing);
      // No time has passed, so the read finished without the write.
      assert.strictEqual(nameOf(yield* Fiber.join(read)), "web-1");
      assert.isFalse(yield* Deferred.isDone(landed));
      yield* TestClock.adjust("6 seconds");
      yield* Deferred.await(landed);
    }).pipe(Effect.provide(runtime));
  }),
);

it.live("records a rename a pinned read sees, with no tab attached", () =>
  Effect.gen(function* () {
    let reported = named("web-1");
    const written = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => reported, (_organizationId, _generation, rows) =>
      Queue.offer(written, nameOf(rows)).pipe(Effect.as("settled" as const)));
    const nextWrite = Queue.take(written).pipe(Effect.timeout("1 second"));
    yield* Effect.gen(function* () {
      assert.deepStrictEqual(yield* namedMachines("org-1"), [{ id: "machine-1", name: "web-1" }]);
      assert.strictEqual(yield* nextWrite, "web-1");
      reported = named("web-2");
      assert.deepStrictEqual(yield* namedMachines("org-1"), [{ id: "machine-1", name: "web-2" }]);
      assert.strictEqual(yield* nextWrite, "web-2");
    }).pipe(Effect.provide(runtime));
  }),
);

it.live("retries a failed write on the next read, and never fails the read", () =>
  Effect.gen(function* () {
    let failuresLeft = 2;
    const attempts = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => named("web-1"), (_organizationId, _generation, rows) => Effect.suspend(() => {
      Queue.offerUnsafe(attempts, nameOf(rows));
      if (failuresLeft > 0) {
        failuresLeft -= 1;
        return Effect.fail(new Error("database unavailable"));
      }
      return Effect.succeed("settled" as const);
    }));
    const nextAttempt = Queue.take(attempts).pipe(Effect.timeout("1 second"));
    yield* Effect.gen(function* () {
      for (let read = 0; read < 3; read += 1) {
        assert.strictEqual(nameOf(yield* firstRuntimeRows("org-1")), "web-1");
        assert.strictEqual(yield* nextAttempt, "web-1");
      }
      assert.strictEqual(failuresLeft, 0);
    }).pipe(Effect.provide(runtime));
  }),
);

it.live("records rows whose only change is a Server's Sealing Key state", () =>
  Effect.gen(function* () {
    let reported = sealing("awaits_recovery");
    const written = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => reported, (_organizationId, _generation, rows) =>
      Queue.offer(written, rows.machines[0]?.machine.runtime.sealing?.kind ?? "").pipe(Effect.as("settled" as const)));
    const nextWrite = Queue.take(written).pipe(Effect.timeout("1 second"));
    yield* Effect.gen(function* () {
      yield* firstRuntimeRows("org-1");
      assert.strictEqual(yield* nextWrite, "awaits_recovery");
      reported = sealing("held");
      yield* firstRuntimeRows("org-1");
      assert.strictEqual(yield* nextWrite, "held");
    }).pipe(Effect.provide(runtime));
  }),
);

// Catches records written for every change the hub sees: a busy Cluster's container churn would write Machine names
// and ask for the Sealing Key ensure many times a second.
it.live("hands a hub's rows to the records only when a Machine row changed", () =>
  Effect.gen(function* () {
    const written = yield* Queue.unbounded<string>();
    const sent = yield* Deferred.make<void>();
    const container = (id: string): Row => ({ kind: "container", row: containerFixture("machine-1", id) });
    const runtime = makeOrganizationRuntimeLayer(
      () => Effect.succeed({ kind: "ready", generation: "current", connections }),
      noPairingChanges,
      [{ write: (_organizationId, _generation, rows) => Queue.offer(written, nameOf(rows)).pipe(Effect.as("settled" as const)) }],
    ).pipe(Layer.provide(makePloyzLayer({
      connect: async () => asTestDouble<Client>()({
        close: async () => {},
        runtime: {
          changes: async function* (): AsyncGenerator<RuntimeChange> {
            yield* changesOf("machine-1", [
              named("web-1"),
              [...named("web-1"), container("c1")],
              [...named("web-1"), container("c1"), container("c2")],
              [...named("web-2"), container("c1"), container("c2")],
              [...named("web-2"), container("c2")],
            ]);
            Effect.runSync(Deferred.succeed(sent, undefined));
            await new Promise(() => {});
          },
        },
      }),
      rows: fakeRuntimeRows,
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      yield* (yield* OrganizationRuntime).attach("org-1", quietTab);
      yield* Deferred.await(sent);
      assert.strictEqual(yield* Queue.take(written).pipe(Effect.timeout("1 second")), "web-1");
      assert.strictEqual(yield* Queue.take(written).pipe(Effect.timeout("1 second")), "web-2");
      yield* Effect.repeat(Effect.yieldNow, { times: 50 });
      assert.strictEqual(yield* Queue.size(written), 0);
    })).pipe(Effect.provide(runtime));
  }),
);

/** Reads `web-1` once more, letting its write run, and returns how many writes it made. */
const writesOfAnotherRead = (writes: Queue.Queue<string>) => Effect.gen(function* () {
  yield* firstRuntimeRows("org-1");
  yield* Effect.repeat(Effect.yieldNow, { times: 20 });
  return yield* Queue.size(writes);
});

it.effect("writes a record that asked again a minute later, and not before", () =>
  Effect.gen(function* () {
    const writes = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => named("web-1"), (_organizationId, _generation, rows) =>
      Queue.offer(writes, nameOf(rows)).pipe(Effect.as("asked" as const)));
    yield* Effect.gen(function* () {
      yield* firstRuntimeRows("org-1");
      assert.strictEqual(yield* Queue.take(writes), "web-1");
      yield* TestClock.adjust(RECORD_REASK_MS - 1);
      assert.strictEqual(yield* writesOfAnotherRead(writes), 0);
      yield* TestClock.adjust(1);
      assert.strictEqual(yield* writesOfAnotherRead(writes), 1);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("rewrites a record that asked only from a fold still live, never from rows a read left behind", () =>
  Effect.scoped(Effect.gen(function* () {
    const writes = yield* Queue.unbounded<string>();
    const record = yield* makeRuntimeRecorder([{ write: () => Queue.offer(writes, "asked").pipe(Effect.as("asked" as const)) }]);
    const rows = { machines: [], incomplete: [] };
    record("org-ended", "g", rows);
    let live = true;
    record("org-live", "g", rows, () => live);
    yield* Effect.repeat(Effect.yieldNow, { times: 20 });
    assert.strictEqual(yield* Queue.size(writes), 2);
    yield* Queue.takeAll(writes);
    yield* TestClock.adjust(RECORD_REASK_MS);
    yield* Effect.repeat(Effect.yieldNow, { times: 20 });
    assert.strictEqual(yield* Queue.size(writes), 1, "only the live fold's record is written again");
    yield* Queue.takeAll(writes);
    live = false;
    yield* TestClock.adjust(2 * RECORD_REASK_MS);
    yield* Effect.repeat(Effect.yieldNow, { times: 20 });
    assert.strictEqual(yield* Queue.size(writes), 0);
  })),
);

it.effect("replays a live hub's own rows, not a one-shot read's that came after them", () =>
  Effect.scoped(Effect.gen(function* () {
    const writes = yield* Queue.unbounded<string>();
    const record = yield* makeRuntimeRecorder([{
      write: (_organizationId, _generation, rows) => Queue.offer(writes, rows.machines.map(({ machine }) => machine.name).join(",")).pipe(Effect.as("asked" as const)),
    }]);
    const rowsOf = (...names: string[]) => ({ machines: names.map((name) => machineRowFixture({ machine: machineFixture(name, name) })), incomplete: [] });
    record("org-1", "g", rowsOf("founder", "joined"), () => true);
    yield* Effect.repeat(Effect.yieldNow, { times: 20 });
    record("org-1", "g", rowsOf("founder"));
    yield* Effect.repeat(Effect.yieldNow, { times: 20 });
    yield* Queue.takeAll(writes);
    yield* TestClock.adjust(RECORD_REASK_MS);
    yield* Effect.repeat(Effect.yieldNow, { times: 20 });
    assert.deepStrictEqual([...(yield* Queue.takeAll(writes))], ["founder,joined"]);
  })),
);

it.effect("waits twice as long before each re-ask, up to the ceiling", () =>
  Effect.gen(function* () {
    const writes = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => named("web-1"), () => Queue.offer(writes, "web-1").pipe(Effect.as("asked" as const)));
    yield* Effect.gen(function* () {
      yield* firstRuntimeRows("org-1");
      assert.strictEqual(yield* Queue.take(writes), "web-1");
      const waits = [1, 2, 4, 8, 16, 32].map((times) => times * RECORD_REASK_MS).concat(RECORD_REASK_CEILING_MS, RECORD_REASK_CEILING_MS);
      for (const wait of waits) {
        yield* TestClock.adjust(wait - 1);
        assert.strictEqual(yield* writesOfAnotherRead(writes), 0, `${wait}ms`);
        yield* TestClock.adjust(1);
        assert.strictEqual(yield* writesOfAnotherRead(writes), 1, `${wait}ms`);
        yield* Queue.take(writes);
      }
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("writes the names on every read while the Sealing Key ensure it asked for waits", () =>
  Effect.gen(function* () {
    let reported = named("web-1");
    const names = yield* Queue.unbounded<string>();
    const asks = yield* Queue.unbounded<string>();
    const runtime = streamingRecords(() => reported, [
      { write: (_organizationId, _generation, rows) => Queue.offer(names, nameOf(rows)).pipe(Effect.as("settled" as const)) },
      { write: () => Queue.offer(asks, "asked").pipe(Effect.as("asked" as const)) },
    ]);
    yield* Effect.gen(function* () {
      for (const name of ["web-1", "web-2", "web-1", "web-2"]) {
        reported = named(name);
        yield* firstRuntimeRows("org-1");
        assert.strictEqual(yield* Queue.take(names), name);
      }
      assert.strictEqual(yield* Queue.size(asks), 1);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("asks from rows whose names failed to write, and writes the names on the next read", () =>
  Effect.gen(function* () {
    let failNames = true;
    const names = yield* Queue.unbounded<string>();
    const asks = yield* Queue.unbounded<string>();
    const runtime = streamingRecords(() => named("web-1"), [
      { write: () => Effect.suspend(() => {
        if (!failNames) return Queue.offer(names, "web-1").pipe(Effect.as("settled" as const));
        failNames = false;
        return Effect.fail(new Error("database unavailable"));
      }) },
      { write: () => Queue.offer(asks, "asked").pipe(Effect.as("asked" as const)) },
    ]);
    yield* Effect.gen(function* () {
      yield* firstRuntimeRows("org-1");
      assert.strictEqual(yield* Queue.take(asks), "asked");
      assert.strictEqual(yield* Queue.size(names), 0);
      yield* firstRuntimeRows("org-1");
      assert.strictEqual(yield* Queue.take(names), "web-1");
      assert.strictEqual(yield* Queue.size(asks), 0);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("asks again at once once the Organization's pairing generation changes", () =>
  Effect.gen(function* () {
    let generation = "first";
    const writes = yield* Queue.unbounded<string>();
    const runtime = makeOrganizationRuntimeLayer(
      () => Effect.succeed({ kind: "ready", generation, connections }),
      noPairingChanges,
      [{ write: (_organizationId, written) => Queue.offer(writes, written).pipe(Effect.as("asked" as const)) }],
    ).pipe(Layer.provide(makePloyzLayer({
      connect: async () => asTestDouble<Client>()({
        close: async () => {},
        runtime: { changes: () => changesOf("machine-1", [named("web-1")]) },
      }),
      rows: fakeRuntimeRows,
    })));
    yield* Effect.gen(function* () {
      yield* firstRuntimeRows("org-1");
      assert.strictEqual(yield* Queue.take(writes), "first");
      assert.strictEqual(yield* writesOfAnotherRead(writes), 0);
      generation = "second";
      assert.strictEqual(yield* writesOfAnotherRead(writes), 1);
      assert.strictEqual(yield* Queue.take(writes), "second");
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("coalesces the rows a slow write outlasts, writing only the latest next", () =>
  Effect.gen(function* () {
    const started = yield* Queue.unbounded<string>();
    const landed = yield* Queue.unbounded<string>();
    const writing = yield* Deferred.make<void>();
    const sent = yield* Deferred.make<void>();
    const runtime = makeOrganizationRuntimeLayer(
      () => Effect.succeed({ kind: "ready", generation: "current", connections }),
      noPairingChanges,
      [{
        write: (_organizationId, _generation, rows) => Effect.gen(function* () {
          const name = nameOf(rows);
          yield* Queue.offer(started, name);
          yield* Deferred.succeed(writing, undefined);
          yield* Effect.sleep("6 seconds");
          yield* Queue.offer(landed, name);
          return "settled" as const;
        }),
      }],
    ).pipe(Layer.provide(makePloyzLayer({
      connect: async () => asTestDouble<Client>()({
        close: async () => {},
        runtime: {
          changes: async function* (): AsyncGenerator<RuntimeChange> {
            const stream = changesOf("machine-1", ["a", "b", "c", "d", "e", "f"].map((name) => named(name)));
            for await (const change of stream) {
              yield change;
              // The other five renames arrive while `a` is being written.
              if (change.t === "ready") await Effect.runPromise(Deferred.await(writing));
            }
            Effect.runSync(Deferred.succeed(sent, undefined));
            await new Promise(() => {});
          },
        },
      }),
      rows: fakeRuntimeRows,
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      yield* (yield* OrganizationRuntime).attach("org-1", quietTab);
      yield* Deferred.await(sent);
      for (const name of ["a", "f"]) {
        assert.strictEqual(yield* Queue.take(started), name);
        yield* TestClock.adjust("6 seconds");
        assert.strictEqual(yield* Queue.take(landed), name);
      }
      assert.strictEqual(yield* Queue.size(started), 0);
    })).pipe(Effect.provide(runtime));
  }),
);

/** A Cluster whose connections query waits for the test to answer it, and whose first frame comes once `framed` resolves. */
const slowQuery = Effect.gen(function* () {
  const queries = yield* Queue.unbounded<() => void>();
  const watching = yield* Deferred.make<void>();
  let interrupted = 0;
  let finished = 0;
  const layer = (framed: Promise<void>) => makeOrganizationRuntimeLayer(
    () => Effect.callback<void>((resume) => { Queue.offerUnsafe(queries, () => resume(Effect.void)); }).pipe(
      Effect.tap(() => Effect.sync(() => { finished += 1; })),
      Effect.onInterrupt(() => Effect.sync(() => { interrupted += 1; })),
      Effect.as({ kind: "ready" as const, generation: "current", connections }),
    ),
    noPairingChanges,
    [],
    undefined,
    () => Effect.succeed({ generation: "current", sealingPublicKey: null }),
  ).pipe(Layer.provide(makePloyzLayer({
    connect: async () => asTestDouble<Client>()({
      close: async () => {},
      runtime: {
        changes: async function* (): AsyncGenerator<RuntimeChange> {
          Effect.runSync(Deferred.succeed(watching, undefined));
          await framed;
          yield* changesOf("machine-1", [named("web-1")]);
        },
      },
    }),
    rows: fakeRuntimeRows,
  })));
  return { layer, queries, watching, interrupted: () => interrupted, finished: () => finished };
});

it.effect("a look-once frame whose connections query takes 8 seconds lets the query finish and reads the frame", () =>
  Effect.gen(function* () {
    const cluster = yield* slowQuery;
    const looking = yield* firstRuntimeRows("org-1").pipe(Effect.provide(cluster.layer(Promise.resolve())), Effect.forkChild);
    const query = yield* Queue.take(cluster.queries);
    yield* TestClock.adjust("8 seconds");
    query();
    assert.strictEqual(nameOf(yield* Fiber.join(looking)), "web-1");
    assert.strictEqual(cluster.finished(), 1);
    assert.strictEqual(cluster.interrupted(), 0);
  }),
);

it.effect("a look-once frame that never comes fails after 5 seconds of Cluster time, however long the query took", () =>
  Effect.gen(function* () {
    const cluster = yield* slowQuery;
    const looking = yield* firstRuntimeRows("org-1").pipe(
      Effect.provide(cluster.layer(new Promise<void>(() => {}))),
      Effect.flip,
      Effect.forkChild,
    );
    const query = yield* Queue.take(cluster.queries);
    yield* TestClock.adjust("8 seconds");
    query();
    yield* Deferred.await(cluster.watching);
    yield* TestClock.adjust("5 seconds");
    assert.isTrue((yield* Fiber.join(looking)) instanceof ClusterOutOfTime);
    assert.strictEqual(cluster.interrupted(), 0);
  }),
);

it.effect("Cluster reads in flight together spend their budget once, and time between reads spends none of it", () =>
  Effect.gen(function* () {
    const lastRead = yield* Deferred.make<void>();
    const reading = Effect.gen(function* () {
      yield* Effect.all([clusterRead(Effect.sleep("6 seconds")), clusterRead(Effect.sleep("6 seconds"))], { concurrency: "unbounded" });
      yield* Effect.sleep("100 seconds");
      return yield* clusterRead(Deferred.succeed(lastRead, undefined).pipe(Effect.andThen(Effect.never)));
    }).pipe(withClusterBudget(10_000), Effect.flip, Effect.forkChild);
    const read = yield* reading;
    yield* TestClock.adjust("106 seconds");
    yield* Effect.raceFirst(Deferred.await(lastRead), Fiber.await(read));
    assert.isUndefined(read.pollUnsafe());
    yield* TestClock.adjust("4 seconds");
    assert.isTrue((yield* Fiber.join(read)) instanceof ClusterOutOfTime);
  }),
);

/** A runtime whose Cluster answers one frame but whose close settles only with `closed`; `closing` succeeds once it starts. */
const slowClosing = (closing: Deferred.Deferred<void>, aborts: ConnectionAborts, closed = new Promise<void>(() => {})) =>
  makeOrganizationRuntimeLayer(() => Effect.succeed({ kind: "ready", generation: "current", connections }), noPairingChanges)
    .pipe(Layer.provide(makePloyzLayer({
      connect: async ({ signal }) => {
        aborts.watch(signal);
        return asTestDouble<Client>()({
          close: () => {
            Effect.runSync(Deferred.succeed(closing, undefined));
            return closed;
          },
          runtime: { changes: () => changesOf("machine-1", [named("web-1")]) },
        });
      },
      rows: fakeRuntimeRows,
    })));

it.effect("a look-once frame answers within its Cluster time, and aborts the connection, when the session never closes", () =>
  Effect.gen(function* () {
    const closing = yield* Deferred.make<void>();
    const aborts = connectionAborts();
    const looking = yield* firstRuntimeRows("org-1").pipe(Effect.provide(slowClosing(closing, aborts)), Effect.forkChild);
    yield* Deferred.await(closing);
    yield* TestClock.adjust("5 seconds");
    assert.strictEqual(nameOf(yield* Fiber.join(looking)), "web-1");
    assert.deepStrictEqual(aborts.aborted(), [true]);
  }),
);

it.effect("a session opened with no Cluster budget waits for its close", () =>
  Effect.gen(function* () {
    const closing = yield* Deferred.make<void>();
    const aborts = connectionAborts();
    let close = () => {};
    const closed = new Promise<void>((resolve) => { close = resolve; });
    const open = yield* Effect.scoped(Effect.gen(function* () {
      yield* (yield* OrganizationRuntime).open("org-1");
    })).pipe(Effect.provide(slowClosing(closing, aborts, closed)), Effect.forkChild);
    yield* Deferred.await(closing);
    yield* TestClock.adjust("1 hour");
    assert.isUndefined(open.pollUnsafe());
    assert.deepStrictEqual(aborts.aborted(), [false]);
    close();
    yield* Fiber.join(open);
    assert.deepStrictEqual(aborts.aborted(), [true]);
  }),
);

it.effect("shares one enrollment session among callers that overlap, and opens another once a call goes unanswered", () =>
  Effect.gen(function* () {
    let dials = 0;
    let closed = 0;
    let answering = true;
    let registering = new RpcError({ code: "forbidden", message: "needs approval", details: { capability: "ployz.machine.join.device-approval.v1" } });
    const ployz = makePloyzLayer({
      connect: async () => {
        dials += 1;
        return asTestDouble<Client>()({
          close: async () => { closed += 1; },
          observeEnrollment: async () => {
            if (answering) return { machines: [], target_versions: [] };
            throw new RpcError({ code: "internal", message: "transport error", details: null });
          },
          register: async () => {
            throw registering;
          },
        });
      },
    });
    const runtime = makeOrganizationRuntimeLayer(() => Effect.succeed({ kind: "ready", generation: "grant-1", connections }), noPairingChanges)
      .pipe(Layer.provide(ployz));
    yield* Effect.gen(function* () {
      const organizationRuntime = yield* OrganizationRuntime;
      const shared = Effect.flatMap(organizationRuntime.open("org-1", undefined, { shared: true }), (session) =>
        session.status === "connected" ? Effect.exit(session.connected.observeEnrollment()) : Effect.die("not connected"));
      const first = yield* Scope.make();
      yield* shared.pipe(Scope.provide(first));
      yield* Effect.scoped(shared);
      assert.strictEqual(dials, 1);
      answering = false;
      yield* Effect.scoped(shared);
      answering = true;
      yield* Effect.scoped(shared);
      assert.strictEqual(dials, 2);
      const register = Effect.flatMap(organizationRuntime.open("org-1", undefined, { shared: true }), (session) =>
        session.status === "connected" ? Effect.exit(session.connected.register(asTestDouble<EnrollmentAssignment>()({}))) : Effect.die("not connected"));
      const second = yield* Scope.make();
      yield* shared.pipe(Scope.provide(second));
      const dialed = dials;
      yield* Effect.scoped(register);
      yield* Effect.scoped(shared);
      assert.strictEqual(dials, dialed);
      registering = new RpcError({ code: "internal", message: "observe failed before Register", details: null });
      yield* Effect.scoped(register);
      yield* Effect.scoped(shared);
      assert.strictEqual(dials, dialed + 1);
      const third = yield* Scope.make();
      yield* shared.pipe(Scope.provide(third));
      const held = dials;
      registering = new RpcError({ code: "unavailable", message: "session closed", details: { reason: "session_closed" } });
      yield* Effect.scoped(register);
      yield* Effect.scoped(shared);
      assert.strictEqual(dials, held + 1);
      yield* Scope.close(third, Exit.void);
      yield* Scope.close(second, Exit.void);
      yield* Scope.close(first, Exit.void);
      while (closed < dials) yield* Effect.yieldNow;
    }).pipe(Effect.provide(runtime));
  }),
);

const fleet: Row[] = Array.from({ length: 250 }, (_, index) => `machine-${index}`).flatMap((id): Row[] => [
  { kind: "machine", row: machineRowFixture({ machine: machineFixture(id, id) }) },
  ...[0, 1, 2].map((copy): Row => ({ kind: "container", row: containerFixture(id, `${id}-c${copy}`) })),
]);

const fleetRuntime = Effect.gen(function* () {
  const dialing = yield* Queue.unbounded<void>();
  const streaming = yield* Queue.unbounded<void>();
  const aborts = connectionAborts();
  let dial = () => {};
  const dialed = new Promise<void>((resolve) => { dial = resolve; });
  let frame = () => {};
  const framed = new Promise<void>((resolve) => { frame = resolve; });
  const counts = { connects: 0, streams: 0 };
  let closes = 0;
  let closing = () => Promise.resolve();
  const pairing = { generation: "current", sealingPublicKey: "key-1" as string | null };
  let witnessed: PairingWitness = () => Effect.sync(() => ({ ...pairing }));
  const layer = makeOrganizationRuntimeLayer(
    () => Effect.sync(() => ({ kind: "ready" as const, generation: pairing.generation, connections, sealingPublicKey: pairing.sealingPublicKey })),
    noPairingChanges,
    [],
    undefined,
    (organizationId) => witnessed(organizationId),
  ).pipe(Layer.provide(makePloyzLayer({
    connect: async ({ signal }) => {
      counts.connects += 1;
      aborts.watch(signal);
      Queue.offerUnsafe(dialing, undefined);
      await Promise.race([dialed, new Promise((_resolve, reject) => signal?.addEventListener("abort", () => reject(new Error("aborted")), { once: true }))]);
      return asTestDouble<Client>()({
        close: () => {
          closes += 1;
          return closing();
        },
        cluster: () => ({ verified: true, foreign: [] }),
        runtime: {
          changes: async function* (): AsyncGenerator<RuntimeChange> {
            counts.streams += 1;
            Queue.offerUnsafe(streaming, undefined);
            await framed;
            yield* changesOf("machine-0", [fleet]);
          },
        },
      });
    },
    rows: fakeRuntimeRows,
  })));
  return {
    layer, dialing, streaming, aborts, counts, pairing, dial, frame,
    closes: () => closes,
    closeWith: (next: () => Promise<void>) => { closing = next; },
    witness: (next: PairingWitness) => { witnessed = next; },
  };
});

const settle = Effect.repeat(Effect.yieldNow, { times: 50 });

const readRows = (organizationId: string) => Effect.flatMap(OrganizationRuntime, (runtime) => runtime.rows(organizationId)).pipe(withClusterBudget(5_000));

it.effect("reads that arrive while the Cluster is connecting share one dial and one stream", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    yield* Effect.gen(function* () {
      const first = yield* firstRuntimeRows("org-1").pipe(Effect.forkChild);
      yield* Queue.take(cluster.dialing);
      const others = yield* Effect.all(Array.from({ length: 49 }, () => firstRuntimeRows("org-1").pipe(Effect.forkChild)));
      yield* settle;
      cluster.dial();
      cluster.frame();
      const read = [yield* Fiber.join(first), ...(yield* Effect.forEach(others, Fiber.join))];
      assert.deepStrictEqual(read.map((rows) => [rows?.machines.length, rows?.containers.length]), Array.from({ length: 50 }, () => [250, 750]));
      assert.deepStrictEqual(cluster.counts, { connects: 1, streams: 1 });
    }).pipe(Effect.provide(cluster.layer));
  }),
);

it.effect("a read that arrives once the stream was asked for reads a stream of its own", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    cluster.dial();
    yield* Effect.gen(function* () {
      const first = yield* firstRuntimeRows("org-1").pipe(Effect.forkChild);
      yield* Queue.take(cluster.streaming);
      const late = yield* firstRuntimeRows("org-1").pipe(Effect.forkChild);
      yield* Queue.take(cluster.streaming);
      cluster.frame();
      assert.strictEqual((yield* Fiber.join(first))?.machines.length, 250);
      assert.strictEqual((yield* Fiber.join(late))?.machines.length, 250);
      assert.deepStrictEqual(cluster.counts, { connects: 2, streams: 2 });
    }).pipe(Effect.provide(cluster.layer));
  }),
);

it.effect("a read that finds another pairing generation or Sealing Key never joins a read of the old one", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    yield* Effect.gen(function* () {
      const reads = [yield* readRows("org-1").pipe(Effect.forkChild)];
      yield* Queue.take(cluster.dialing);
      cluster.pairing.sealingPublicKey = "key-2";
      reads.push(yield* readRows("org-1").pipe(Effect.forkChild));
      yield* Queue.take(cluster.dialing);
      cluster.pairing.sealingPublicKey = null;
      reads.push(yield* readRows("org-1").pipe(Effect.forkChild));
      yield* Queue.take(cluster.dialing);
      cluster.pairing.generation = "replacement";
      reads.push(yield* readRows("org-1").pipe(Effect.forkChild));
      yield* Queue.take(cluster.dialing);
      cluster.dial();
      cluster.frame();
      assert.deepStrictEqual(yield* Effect.forEach(reads, (read) => Effect.map(Fiber.join(read), ({ kind }) => kind)), ["unreachable", "unreachable", "unreachable", "rows"]);
      assert.deepStrictEqual(cluster.counts, { connects: 4, streams: 4 });
    }).pipe(Effect.provide(cluster.layer));
  }),
);

it.effect("a read whose Servers load under another pairing than it found is unreachable, and dials nothing", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    yield* Effect.gen(function* () {
      cluster.witness(() => Effect.succeed({ generation: "current", sealingPublicKey: "key-0" }));
      assert.deepStrictEqual(yield* readRows("org-1"), { kind: "unreachable" });
      cluster.witness(() => Effect.succeed({ generation: "earlier", sealingPublicKey: "key-1" }));
      assert.deepStrictEqual(yield* readRows("org-1"), { kind: "unreachable" });
      cluster.witness(() => Effect.succeed(null));
      assert.deepStrictEqual(yield* readRows("org-1"), { kind: "unpaired" });
      assert.strictEqual(yield* firstRuntimeRows("org-1"), null);
      assert.deepStrictEqual(cluster.counts, { connects: 0, streams: 0 });
    }).pipe(Effect.provide(cluster.layer));
  }),
);

it.effect("one read running out of Cluster time leaves the others it shares a dial with reading", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    yield* Effect.gen(function* () {
      const hurried = yield* firstRuntimeRows("org-1").pipe(Effect.flip, Effect.forkChild);
      yield* Queue.take(cluster.dialing);
      const patient = yield* sharedRuntimeRows("org-1").pipe(withClusterBudget(20_000), Effect.forkChild);
      yield* settle;
      yield* TestClock.adjust("5 seconds");
      assert.instanceOf(yield* Fiber.join(hurried), ClusterOutOfTime);
      assert.isUndefined(patient.pollUnsafe());
      cluster.dial();
      cluster.frame();
      assert.strictEqual((yield* Fiber.join(patient))?.machines.length, 250);
      assert.deepStrictEqual(cluster.counts, { connects: 1, streams: 1 });
    }).pipe(Effect.provide(cluster.layer));
  }),
);

it.effect("the dial is aborted once every read that shared it gave up, and the next read dials anew", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    yield* Effect.gen(function* () {
      const reads = [yield* firstRuntimeRows("org-1").pipe(Effect.flip, Effect.forkChild)];
      yield* Queue.take(cluster.dialing);
      reads.push(yield* firstRuntimeRows("org-1").pipe(Effect.flip, Effect.forkChild));
      yield* settle;
      yield* TestClock.adjust("5 seconds");
      for (const read of reads) assert.instanceOf(yield* Fiber.join(read), ClusterOutOfTime);
      yield* settle;
      assert.deepStrictEqual(cluster.aborts.aborted(), [true]);
      cluster.dial();
      cluster.frame();
      assert.strictEqual((yield* firstRuntimeRows("org-1"))?.machines.length, 250);
      assert.deepStrictEqual(cluster.counts, { connects: 2, streams: 1 });
    }).pipe(Effect.provide(cluster.layer));
  }),
);

it.effect("a removal while a shared read loads its Servers leaves it unpaired, and later reads don't join it", () =>
  Effect.gen(function* () {
    const loading = yield* Deferred.make<void>();
    const loaded = yield* Deferred.make<void>();
    let dialed = 0;
    const runtime = makeOrganizationRuntimeLayer(() => Effect.gen(function* () {
      yield* Deferred.succeed(loading, undefined);
      yield* Deferred.await(loaded);
      return { kind: "ready" as const, generation: "current", connections };
    }), noPairingChanges, [], undefined, () => Effect.succeed({ generation: "current", sealingPublicKey: null })).pipe(Layer.provide(makePloyzLayer({
      connect: async () => { dialed += 1; throw new Error("must not dial"); },
    })));
    yield* Effect.gen(function* () {
      const service = yield* OrganizationRuntime;
      const reading = yield* readRows("org-1").pipe(Effect.forkChild);
      yield* Deferred.await(loading);
      yield* service.cancel("org-1", "current");
      const later = yield* readRows("org-1").pipe(Effect.forkChild);
      yield* Deferred.succeed(loaded, undefined);
      assert.deepStrictEqual(yield* Fiber.join(reading), { kind: "unpaired" });
      assert.deepStrictEqual(yield* Fiber.join(later), { kind: "unreachable" });
      assert.strictEqual(dialed, 1);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("a removal that lands while the rows are on their way leaves the read unpaired", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    cluster.dial();
    yield* Effect.gen(function* () {
      const reading = yield* readRows("org-1").pipe(Effect.forkChild);
      yield* Queue.take(cluster.streaming);
      yield* (yield* OrganizationRuntime).cancel("org-1", "current");
      cluster.frame();
      assert.deepStrictEqual(yield* Fiber.join(reading), { kind: "unpaired" });
    }).pipe(Effect.provide(cluster.layer));
  }),
);

it.effect("rows read under a pairing that changed before they came back are never handed over", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    cluster.dial();
    yield* Effect.gen(function* () {
      const replaced = yield* readRows("org-1").pipe(Effect.forkChild);
      yield* Queue.take(cluster.streaming);
      cluster.pairing.generation = "replacement";
      cluster.frame();
      assert.deepStrictEqual(yield* Fiber.join(replaced), { kind: "unreachable" });
      let witnessed = 0;
      cluster.witness(() => Effect.sync(() => (witnessed += 1) === 1 ? { ...cluster.pairing } : null));
      assert.deepStrictEqual(yield* readRows("org-1"), { kind: "unpaired" });
      assert.deepStrictEqual(cluster.counts, { connects: 2, streams: 2 });
    }).pipe(Effect.provide(cluster.layer));
  }),
);

it.effect("a pairing check that outlasts the budget after the rows came back still hands them over", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    const checking = yield* Queue.unbounded<void>();
    let witnessed = 0;
    cluster.witness(() => Effect.suspend(() => (witnessed += 1) === 1
      ? Effect.succeed({ ...cluster.pairing })
      : Queue.offer(checking, undefined).pipe(Effect.andThen(Effect.sleep("3 seconds")), Effect.as({ ...cluster.pairing }))));
    cluster.dial();
    cluster.frame();
    yield* Effect.gen(function* () {
      const reading = yield* sharedRuntimeRows("org-1").pipe(withClusterBudget(1_000), Effect.forkChild);
      yield* Queue.take(checking);
      yield* TestClock.adjust("3 seconds");
      assert.strictEqual((yield* Fiber.join(reading))?.machines.length, 250);
    }).pipe(Effect.provide(cluster.layer));
  }),
);

/** `cluster`'s witness answers the first check and never the one after the rows came back, which it announces on the queue it returns. */
const stallingRecheck = (cluster: Effect.Success<typeof fleetRuntime>) => Effect.gen(function* () {
  const rechecking = yield* Queue.unbounded<void>();
  let witnessed = 0;
  cluster.witness(() => Effect.suspend(() => (witnessed += 1) === 1
    ? Effect.succeed({ ...cluster.pairing })
    : Queue.offer(rechecking, undefined).pipe(Effect.andThen(Effect.never))));
  return rechecking;
});

it.effect("a pairing check that never comes back makes the read unreachable at its deadline, its session already closed", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    const rechecking = yield* stallingRecheck(cluster);
    cluster.dial();
    cluster.frame();
    yield* Effect.gen(function* () {
      const reading = yield* readRows("org-1").pipe(Effect.forkChild);
      yield* Queue.take(rechecking);
      assert.strictEqual(cluster.closes(), 1);
      yield* TestClock.adjust(PAIRING_RECHECK_TIMEOUT);
      assert.deepStrictEqual(yield* Fiber.join(reading), { kind: "unreachable" });
    }).pipe(Effect.provide(cluster.layer));
  }),
);

it.effect("the last read leaving while its pairing check hangs leaves at once", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    const rechecking = yield* stallingRecheck(cluster);
    cluster.dial();
    cluster.frame();
    yield* Effect.gen(function* () {
      const reading = yield* readRows("org-1").pipe(Effect.forkChild);
      yield* Queue.take(rechecking);
      yield* Fiber.interrupt(reading);
      assert.strictEqual(cluster.closes(), 1);
    }).pipe(Effect.provide(cluster.layer));
  }),
);

it.effect("a session slow to close spends none of the Cluster time of the reads that shared it", () =>
  Effect.gen(function* () {
    const cluster = yield* fleetRuntime;
    const closing = yield* Queue.unbounded<void>();
    cluster.closeWith(() => {
      Queue.offerUnsafe(closing, undefined);
      return new Promise(() => {});
    });
    cluster.dial();
    cluster.frame();
    yield* Effect.gen(function* () {
      const reading = yield* sharedRuntimeRows("org-1").pipe(withClusterBudget(1_000), Effect.forkChild);
      yield* Queue.take(closing);
      yield* TestClock.adjust(SESSION_CLOSE_CLUSTER_MS);
      assert.strictEqual((yield* Fiber.join(reading))?.machines.length, 250);
    }).pipe(Effect.provide(cluster.layer));
  }),
);
