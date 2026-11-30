import type { Client, Connection, EnrollmentAssignment, MachineId, RuntimeWatchView } from "@ployz/sdk";
import { assert, it } from "@effect/vitest";
import { Deferred, Effect, Exit, Fiber, Layer, Queue, Scope } from "effect";
import * as TestClock from "effect/testing/TestClock";
import { asTestDouble } from "#/lib/test-double";
import {
  ClusterOutOfTime,
  clusterRead,
  firstRuntimeFrame,
  type FrameRecord,
  makeOrganizationRuntimeLayer,
  ORGANIZATION_CONNECT_TIMEOUT,
  PAIRING_CHANGE_POLL,
  PAIRING_CHECK_FAILURE_LIMIT,
  FRAME_REASK_CEILING_MS,
  FRAME_REASK_MS,
  OrganizationRuntime,
  settledByName,
  withClusterBudget,
} from "#/modules/runtime/organization-runtime.server";
import { runtimeSealingDigest } from "#/modules/machines/runtime-frame-records.server";
import { OrganizationChangeLogFailure } from "#/collections/change-log/change-log.server";
import { noPairingChanges } from "#/test/organization-runtime";
import { type ConnectionAborts, connectionAborts } from "#/test/connection-aborts";
import { makePloyzLayer, PloyzProviderError, RpcError } from "#/modules/runtime/ployz.server";
import { runtimeWatchFrameFixture } from "#/modules/runtime/runtime-watch-frame.test-fixture";
import { namedMachines } from "#/modules/volume-run/volume-run.rows.server";

const connections: Connection[] = [
  { management: "ployz1:preferred" },
  { management: "ployz1:spare" },
];

/** A Runtime Watch frame reporting one Machine, `machine-1`, named `name`. */
const named = (name: string) => asTestDouble<RuntimeWatchView>()({ machines: [{ machine: { id: "machine-1", name, runtime: {} } }] });

const sealing = (kind: "awaits_recovery" | "held") => asTestDouble<RuntimeWatchView>()({
  machines: [{ machine: { id: "machine-1", name: "web-1", runtime: { sealing: { kind, public_key: `${"A".repeat(43)}=` } } } }],
});

/** A runtime whose one Cluster streams what `frames` returns on each watch, writing each frame with `write`. */
const streamingRecords = (frames: () => readonly RuntimeWatchView[], records: readonly FrameRecord[]) =>
  makeOrganizationRuntimeLayer(() => Effect.succeed({ kind: "ready", generation: "current", connections }), noPairingChanges, records)
  .pipe(Layer.provide(makePloyzLayer({
    connect: async () => asTestDouble<Client>()({
      close: async () => {},
      runtime: { watch: async function* () { yield* frames(); } },
    }),
  })));

const streamingRuntime = (frames: () => readonly RuntimeWatchView[], write: FrameRecord["write"], digest = settledByName.digest) =>
  streamingRecords(frames, [{ digest, write }]);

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

it.effect("returns a frame by the caller's deadline without waiting on its write, and the write still lands", () =>
  Effect.gen(function* () {
    const writing = yield* Deferred.make<void>();
    const landed = yield* Deferred.make<void>();
    const runtime = streamingRuntime(() => [named("web-1")], () => Deferred.succeed(writing, undefined).pipe(
      // Longer than every deadline on the read.
      Effect.andThen(Effect.sleep("6 seconds")),
      Effect.andThen(Deferred.succeed(landed, undefined)),
      Effect.as("settled" as const),
    ));
    yield* Effect.gen(function* () {
      const read = yield* firstRuntimeFrame("org-1").pipe(Effect.timeout("1 second"), Effect.forkChild);
      yield* Deferred.await(writing);
      // No time has passed, so the read finished without the write.
      assert.deepStrictEqual(yield* Fiber.join(read), named("web-1"));
      assert.isFalse(yield* Deferred.isDone(landed));
      yield* TestClock.adjust("6 seconds");
      yield* Deferred.await(landed);
    }).pipe(Effect.provide(runtime));
  }),
);

it.live("records a rename a direct frame read sees, with no live watch open", () =>
  Effect.gen(function* () {
    let reported = named("web-1");
    const written = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => [reported], (_organizationId, _generation, frame) =>
      Queue.offer(written, frame.machines[0]?.machine.name ?? "").pipe(Effect.as("settled" as const)));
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

it.live("retries a failed name write on the next frame until it lands, then skips the names it wrote", () =>
  Effect.gen(function* () {
    let reported = named("one");
    let failuresLeft = 2;
    const attempts = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => [reported], (_organizationId, _generation, frame) => Effect.suspend(() => {
      const name = frame.machines[0]?.machine.name ?? "";
      Queue.offerUnsafe(attempts, name);
      if (name === "two" && failuresLeft > 0) {
        failuresLeft -= 1;
        return Effect.fail(new Error("database unavailable"));
      }
      return Effect.succeed("settled" as const);
    }));
    const nextAttempt = Queue.take(attempts).pipe(Effect.timeout("1 second"));
    yield* Effect.gen(function* () {
      // A failed write never fails the read that carried the frame.
      assert.deepStrictEqual(yield* firstRuntimeFrame("org-1"), named("one"));
      assert.strictEqual(yield* nextAttempt, "one");
      reported = named("two");
      for (let read = 0; read < 3; read += 1) {
        assert.deepStrictEqual(yield* firstRuntimeFrame("org-1"), named("two"));
        assert.strictEqual(yield* nextAttempt, "two");
      }
      // `two` landed on the third try, so reading it again writes nothing: the next write is `three`.
      yield* firstRuntimeFrame("org-1");
      reported = named("three");
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* nextAttempt, "three");
    }).pipe(Effect.provide(runtime));
  }),
);

it.live("records a frame whose only change is a Server's Sealing Key state", () =>
  Effect.gen(function* () {
    let reported = sealing("awaits_recovery");
    const written = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => [reported], (_organizationId, _generation, frame) =>
      Queue.offer(written, frame.machines[0]?.machine.runtime.sealing?.kind ?? "").pipe(Effect.as("settled" as const)), runtimeSealingDigest);
    const nextWrite = Queue.take(written).pipe(Effect.timeout("1 second"));
    yield* Effect.gen(function* () {
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* nextWrite, "awaits_recovery");
      reported = sealing("held");
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* nextWrite, "held");
    }).pipe(Effect.provide(runtime));
  }),
);

/** Reads `web-1` once more, letting its write run, and returns how many writes it made. */
const writesOfAnotherRead = (writes: Queue.Queue<string>) => Effect.gen(function* () {
  yield* firstRuntimeFrame("org-1");
  yield* Effect.repeat(Effect.yieldNow, { times: 20 });
  return yield* Queue.size(writes);
});

it.effect("writes an identical frame again a minute after its write asked a job, and not before", () =>
  Effect.gen(function* () {
    const writes = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => [named("web-1")], (_organizationId, _generation, frame) =>
      Queue.offer(writes, frame.machines[0]?.machine.name ?? "").pipe(Effect.as("asked" as const)));
    yield* Effect.gen(function* () {
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* Queue.take(writes), "web-1");
      yield* TestClock.adjust(FRAME_REASK_MS - 1);
      assert.strictEqual(yield* writesOfAnotherRead(writes), 0);
      yield* TestClock.adjust(1);
      assert.strictEqual(yield* writesOfAnotherRead(writes), 1);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("waits twice as long before each re-ask of a frame, up to the ceiling", () =>
  Effect.gen(function* () {
    const writes = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => [named("web-1")], () => Queue.offer(writes, "web-1").pipe(Effect.as("asked" as const)));
    yield* Effect.gen(function* () {
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* Queue.take(writes), "web-1");
      const waits = [1, 2, 4, 8, 16, 32].map((times) => times * FRAME_REASK_MS).concat(FRAME_REASK_CEILING_MS, FRAME_REASK_CEILING_MS);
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

it.effect("names every read whose names differ, and asks once while those reads report the same Sealing Key state", () =>
  Effect.gen(function* () {
    let reported = named("web-1");
    const names = yield* Queue.unbounded<string>();
    const asks = yield* Queue.unbounded<string>();
    const runtime = streamingRecords(() => [reported], [
      { digest: settledByName.digest, write: (_organizationId, _generation, frame) =>
        Queue.offer(names, frame.machines[0]?.machine.name ?? "").pipe(Effect.as("settled" as const)) },
      { digest: runtimeSealingDigest, write: () => Queue.offer(asks, "asked").pipe(Effect.as("asked" as const)) },
    ]);
    yield* Effect.gen(function* () {
      for (const name of ["web-1", "web-2", "web-1", "web-2"]) {
        reported = named(name);
        yield* firstRuntimeFrame("org-1");
        assert.strictEqual(yield* Queue.take(names), name);
      }
      assert.strictEqual(yield* Queue.size(asks), 1);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("asks from a frame whose names failed to write, and writes the names on the next read", () =>
  Effect.gen(function* () {
    let failNames = true;
    const names = yield* Queue.unbounded<string>();
    const asks = yield* Queue.unbounded<string>();
    const runtime = streamingRecords(() => [named("web-1")], [
      { digest: settledByName.digest, write: () => Effect.suspend(() => {
        if (!failNames) return Queue.offer(names, "web-1").pipe(Effect.as("settled" as const));
        failNames = false;
        return Effect.fail(new Error("database unavailable"));
      }) },
      { digest: runtimeSealingDigest, write: () => Queue.offer(asks, "asked").pipe(Effect.as("asked" as const)) },
    ]);
    yield* Effect.gen(function* () {
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* Queue.take(asks), "asked");
      assert.strictEqual(yield* Queue.size(names), 0);
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* Queue.take(names), "web-1");
      assert.strictEqual(yield* Queue.size(asks), 0);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("names a Server again when its name goes back to one it had", () =>
  Effect.gen(function* () {
    let reported = named("web-1");
    const writes = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => [reported], (_organizationId, _generation, frame) =>
      Queue.offer(writes, frame.machines[0]?.machine.name ?? "").pipe(Effect.as("settled" as const)));
    yield* Effect.gen(function* () {
      for (const name of ["web-1", "web-2", "web-1"]) {
        reported = named(name);
        yield* firstRuntimeFrame("org-1");
        assert.strictEqual(yield* Queue.take(writes), name);
      }
      assert.strictEqual(yield* writesOfAnotherRead(writes), 0);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("asks at once, with a fresh wait, for a frame that asked before once another frame settled in between", () =>
  Effect.gen(function* () {
    let reported = named("web-1");
    const writes = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => [reported], (_organizationId, _generation, frame) => {
      const name = frame.machines[0]?.machine.name ?? "";
      return Queue.offer(writes, name).pipe(Effect.as(name === "web-1" ? ("asked" as const) : ("settled" as const)));
    });
    yield* Effect.gen(function* () {
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* Queue.take(writes), "web-1");
      reported = named("web-2");
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* Queue.take(writes), "web-2");
      // The gap the first frame reported closed, so the same frame coming back is a new gap, asked at once.
      reported = named("web-1");
      assert.strictEqual(yield* writesOfAnotherRead(writes), 1);
      yield* Queue.take(writes);
      yield* TestClock.adjust(FRAME_REASK_MS - 1);
      assert.strictEqual(yield* writesOfAnotherRead(writes), 0);
      yield* TestClock.adjust(1);
      assert.strictEqual(yield* writesOfAnotherRead(writes), 1);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("forgets what it settled once the Organization's pairing generation changes", () =>
  Effect.gen(function* () {
    let generation = "first";
    const writes = yield* Queue.unbounded<string>();
    const runtime = makeOrganizationRuntimeLayer(
      () => Effect.succeed({ kind: "ready", generation, connections }),
      noPairingChanges,
      [{ digest: settledByName.digest, write: (_organizationId, written) => Queue.offer(writes, written).pipe(Effect.as("settled" as const)) }],
    ).pipe(Layer.provide(makePloyzLayer({
      connect: async () => asTestDouble<Client>()({
        close: async () => {},
        runtime: { watch: async function* () { yield named("web-1"); } },
      }),
    })));
    yield* Effect.gen(function* () {
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* Queue.take(writes), "first");
      assert.strictEqual(yield* writesOfAnotherRead(writes), 0);
      generation = "second";
      assert.strictEqual(yield* writesOfAnotherRead(writes), 1);
      assert.strictEqual(yield* Queue.take(writes), "second");
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("never writes an identical frame again once its write settled", () =>
  Effect.gen(function* () {
    const writes = yield* Queue.unbounded<string>();
    const runtime = streamingRuntime(() => [named("web-1")], (_organizationId, _generation, frame) =>
      Queue.offer(writes, frame.machines[0]?.machine.name ?? "").pipe(Effect.as("settled" as const)));
    yield* Effect.gen(function* () {
      yield* firstRuntimeFrame("org-1");
      assert.strictEqual(yield* Queue.take(writes), "web-1");
      yield* TestClock.adjust("1 hour");
      assert.strictEqual(yield* writesOfAnotherRead(writes), 0);
    }).pipe(Effect.provide(runtime));
  }),
);

it.effect("coalesces the frames a slow write outlasts, writing only the latest next", () =>
  Effect.gen(function* () {
    const started = yield* Queue.unbounded<string>();
    const landed = yield* Queue.unbounded<string>();
    const writing = yield* Deferred.make<void>();
    const later = ["b", "c", "d", "e", "f"].map(named);
    const runtime = makeOrganizationRuntimeLayer(
      () => Effect.succeed({ kind: "ready", generation: "current", connections }),
      noPairingChanges,
      [{
        digest: settledByName.digest,
        write: (_organizationId, _generation, frame) => Effect.gen(function* () {
          const name = frame.machines[0]?.machine.name ?? "";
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
          watch: async function* () {
            yield named("a");
            // The other five frames arrive while `a` is being written.
            await Effect.runPromise(Deferred.await(writing));
            yield* later;
          },
        },
      }),
    })));
    yield* Effect.scoped(Effect.gen(function* () {
      const session = yield* (yield* OrganizationRuntime).open("org-1");
      if (session.status !== "connected") throw new Error("Cluster not connected");
      const watched = yield* session.connected.watch();
      const frames = yield* Effect.promise(async () => {
        const read: RuntimeWatchView[] = [];
        for await (const frame of watched) read.push(frame);
        return read;
      });
      assert.strictEqual(frames.length, 6);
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
  ).pipe(Layer.provide(makePloyzLayer({
    connect: async () => asTestDouble<Client>()({
      close: async () => {},
      runtime: {
        watch: async function* (): AsyncGenerator<RuntimeWatchView> {
          Effect.runSync(Deferred.succeed(watching, undefined));
          await framed;
          yield runtimeWatchFrameFixture();
        },
      },
    }),
  })));
  return { layer, queries, watching, interrupted: () => interrupted, finished: () => finished };
});

it.effect("a look-once frame whose connections query takes 8 seconds lets the query finish and reads the frame", () =>
  Effect.gen(function* () {
    const cluster = yield* slowQuery;
    const looking = yield* firstRuntimeFrame("org-1").pipe(Effect.provide(cluster.layer(Promise.resolve())), Effect.forkChild);
    const query = yield* Queue.take(cluster.queries);
    yield* TestClock.adjust("8 seconds");
    query();
    assert.deepStrictEqual(yield* Fiber.join(looking), runtimeWatchFrameFixture());
    assert.strictEqual(cluster.finished(), 1);
    assert.strictEqual(cluster.interrupted(), 0);
  }),
);

it.effect("a look-once frame that never comes fails after 5 seconds of Cluster time, however long the query took", () =>
  Effect.gen(function* () {
    const cluster = yield* slowQuery;
    const looking = yield* firstRuntimeFrame("org-1").pipe(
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
          runtime: { watch: async function* () { yield runtimeWatchFrameFixture(); } },
        });
      },
    })));

it.effect("a look-once frame answers within its Cluster time, and aborts the connection, when the session never closes", () =>
  Effect.gen(function* () {
    const closing = yield* Deferred.make<void>();
    const aborts = connectionAborts();
    const looking = yield* firstRuntimeFrame("org-1").pipe(Effect.provide(slowClosing(closing, aborts)), Effect.forkChild);
    yield* Deferred.await(closing);
    yield* TestClock.adjust("5 seconds");
    assert.deepStrictEqual(yield* Fiber.join(looking), runtimeWatchFrameFixture());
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
