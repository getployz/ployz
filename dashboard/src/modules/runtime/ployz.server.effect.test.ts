import type { Client, Connection, Row, RuntimeChange, RuntimeView } from "@ployz/sdk";
import { assert, it } from "@effect/vitest";
import { Deferred, Effect, Fiber } from "effect";
import { asTestDouble } from "#/lib/test-double";
import { ClusterOutOfTime } from "#/modules/runtime/organization-runtime.server";
import {
  closeCutWarning,
  foldRuntimeRows,
  makePloyzLayer,
  Ployz,
  PloyzProviderError,
} from "#/modules/runtime/ployz.server";
import { machineFixture, machineRowFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { changesOf, fakeRuntimeRows } from "#/test/runtime-rows-fake";

const options = {
  connections: [{ management: "ployz1:candidate" }] satisfies Connection[],
};


it.effect("scopes each connected Ployz session", () =>
  Effect.gen(function* () {
    let opened = 0;
    const signals: AbortSignal[] = [];
    let closed = 0;
    const layer = makePloyzLayer({
      connect: async (options) => {
        if (!("signal" in options) || !options.signal) throw new Error("missing connection signal");
        signals.push(options.signal);
        opened += 1;
        return asTestDouble<Client>()({
          close: async () => {
            closed += 1;
          },
        });
      },
    });

    yield* Effect.scoped(
      Effect.gen(function* () {
        const ployz = yield* Ployz;
        yield* ployz.connect(options);
        assert.strictEqual(opened, 1);
        assert.isFalse(signals[0]?.aborted);
        assert.strictEqual(closed, 0);
      }),
    ).pipe(Effect.provide(layer));

    assert.strictEqual(closed, 1);
    assert.isTrue(signals[0]?.aborted);
  }),
);

it.effect("classifies provider connection failures", () =>
  Effect.gen(function* () {
    const layer = makePloyzLayer({
      connect: async () => {
        throw new Error("token=provider-secret");
      },
    });

    const error = yield* Effect.scoped(
      Effect.gen(function* () {
        const ployz = yield* Ployz;
        return yield* ployz.connect(options);
      }),
    ).pipe(Effect.provide(layer), Effect.flip);

    assert.instanceOf(error, PloyzProviderError);
    assert.strictEqual(error.operation, "connect");
    assert.instanceOf(error.cause, Error);
  }),
);

it.effect("cancels an in-flight SDK connection when its fiber is interrupted", () =>
  Effect.gen(function* () {
    const started = yield* Deferred.make<AbortSignal>();
    const layer = makePloyzLayer({
      connect: (options) => new Promise<Client>((_resolve, reject) => {
        if (!("signal" in options) || !options.signal) throw new Error("missing connection signal");
        const signal = options.signal;
        signal.addEventListener("abort", () => reject(new Error("cancelled")), { once: true });
        Effect.runSync(Deferred.succeed(started, signal));
      }),
    });
    const fiber = yield* Effect.scoped(
      Effect.flatMap(Ployz, (ployz) => ployz.connect(options)),
    ).pipe(Effect.provide(layer), Effect.forkChild);
    const signal = yield* Deferred.await(started);
    assert.isFalse(signal.aborted);
    yield* Fiber.interrupt(fiber);
    assert.isTrue(signal.aborted);
  }),
);

const rpcError = (code: string, message: string) => Object.assign(new Error(message), { code });

const failing = (next: () => Promise<IteratorResult<RuntimeChange>>) => () => ({
  [Symbol.asyncIterator]: () => ({ next }),
});

/** A stream that sends `views` as a snapshot then live rows, and then stays open saying nothing, as a quiet Cluster. */
const quietAfter = (views: readonly (readonly Row[])[]) => () => (async function* () {
  yield* changesOf("m1", views);
  await new Promise(() => {});
})();

const machine = (id: string, heard?: "answered" | "unanswered"): Row => ({
  kind: "machine",
  row: { ...machineRowFixture({ machine: machineFixture(id, id) }), heard },
});

it.live("marks rows worth waiting for when none were ready in time or the transport dropped", () =>
  Effect.gen(function* () {
    const silent = yield* foldRuntimeRows(failing(() => new Promise(() => {})), fakeRuntimeRows(), 1).pipe(Effect.flip);
    const dropped = yield* foldRuntimeRows(failing(() => Promise.reject(rpcError("unavailable", "connection reset"))), fakeRuntimeRows(), 1_000).pipe(Effect.flip);

    assert.isTrue(silent.waitable);
    assert.isTrue(dropped.waitable);
  }),
);

it.effect("marks rows not worth waiting for when the Cluster answered with an error or ended the stream before ready", () =>
  Effect.gen(function* () {
    const refused = yield* foldRuntimeRows(failing(() => Promise.reject(rpcError("internal", "decode failed"))), fakeRuntimeRows(), 1_000).pipe(Effect.flip);
    const ended = yield* foldRuntimeRows(() => (async function* () {
      yield { t: "snapshot", entry: "m1" } as RuntimeChange;
    })(), fakeRuntimeRows(), 1_000).pipe(Effect.flip);

    assert.isFalse(refused.waitable);
    assert.isFalse(ended.waitable);
  }),
);

// Catches a pinned read that answers from the snapshot when its settle asks for more, or that waits out its patience
// once later rows settle it.
it.live("reads past the snapshot until the rows settle, and answers with the last rows when patience runs out", () =>
  Effect.gen(function* () {
    const heard = (view: RuntimeView) => view.machines.every((row) => row.heard !== undefined);
    const settled = yield* foldRuntimeRows(
      quietAfter([[machine("m1", "answered"), machine("m2")], [machine("m1", "answered"), machine("m2", "unanswered")]]),
      fakeRuntimeRows(), 1, { settled: heard, patienceMs: 5_000 },
    );
    const impatient = yield* foldRuntimeRows(
      quietAfter([[machine("m1", "answered"), machine("m2")]]),
      fakeRuntimeRows(), 1, { settled: heard, patienceMs: 20 },
    );

    assert.deepStrictEqual(settled.machines.map((row) => row.heard), ["answered", "unanswered"]);
    assert.deepStrictEqual(impatient.machines.map((row) => row.heard), ["answered", undefined]);
  }),
);

it("says a cut close ran out of time only when its Cluster time did, and otherwise names the failure", () => {
  assert.strictEqual(closeCutWarning(new ClusterOutOfTime({ inFlight: true })), "The Ployz session didn't close in time, so its connection was aborted.");
  assert.strictEqual(
    closeCutWarning(new PloyzProviderError({ operation: "close", cause: new Error("boom") })),
    "The Ployz session's close failed with PloyzProviderError, so its connection was aborted.",
  );
  assert.strictEqual(
    closeCutWarning(new Error("socket hang up")),
    "The Ployz session's close failed with socket hang up, so its connection was aborted.",
  );
  assert.strictEqual(closeCutWarning(new TypeError()), "The Ployz session's close failed with TypeError, so its connection was aborted.");
});
