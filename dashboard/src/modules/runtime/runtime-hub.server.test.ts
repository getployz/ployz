import type { Row, RuntimeChange } from "@ployz/sdk";
import { assert, describe, it } from "@effect/vitest";
import { Effect, Exit, Scope } from "effect";
import { expect, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { PloyzProviderError, type PloyzSession } from "#/modules/runtime/ployz.server";
import { type HubSession, makeRuntimeHubs, type RuntimeTap, unreachableReason } from "#/modules/runtime/runtime-hub.server";
import { containerFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import type { RuntimeHubStatus } from "#/modules/runtime/runtime.collection";
import { changesOf, fakeRuntimeRows } from "#/test/runtime-rows-fake";

const container = (id: string): Row => ({ kind: "container", row: containerFixture("m1", id) });

/** How a stream ends once it has sent its rows: cleanly, with an error, or never. */
type Ending = "clean" | "open" | Error;

const streamOf = (views: readonly (readonly Row[])[], ending: Ending) => (async function* (): AsyncGenerator<RuntimeChange> {
  yield* changesOf("m1", views);
  if (ending === "open") await new Promise(() => {});
  if (ending instanceof Error) throw ending;
})();

type Heard =
  | { readonly t: "status"; readonly status: RuntimeHubStatus["status"] }
  | { readonly t: "snapshot"; readonly keys: readonly string[] }
  | { readonly t: "rows"; readonly ops: readonly string[] }
  | { readonly t: "close" };

/** A tab that records what the hub tells it, in order. */
function tab() {
  const heard: Heard[] = [];
  const tap: RuntimeTap = {
    status: (status) => heard.push({ t: "status", status: status.status }),
    snapshot: (rows) => heard.push({ t: "snapshot", keys: rows.map((row) => row.key).sort() }),
    rows: (ops) => heard.push({ t: "rows", ops: ops.map((op) => `${op.op} ${op.key}`) }),
    close: () => heard.push({ t: "close" }),
  };
  return { heard, tap };
}

/** Hubs whose sessions serve `streams` in turn, one per open; an open past the last stays open saying nothing. */
function hubsOver(streams: Array<(signal: AbortSignal) => AsyncIterable<RuntimeChange>>, sessions: Array<() => HubSession> = []) {
  const opened: AbortSignal[] = [];
  let opens = 0;
  const open = () => Effect.sync((): HubSession => {
    const index = opens++;
    const session = sessions[index];
    if (session !== undefined) return session();
    return {
      status: "connected",
      generation: "g1",
      observe: () => {},
      session: asTestDouble<PloyzSession>()({
        changes: (options?: { signal?: AbortSignal }) => Effect.sync(() => {
          const signal = options?.signal ?? new AbortController().signal;
          opened.push(signal);
          return (streams[index] ?? (() => streamOf([], "open")))(signal);
        }),
      }),
    };
  });
  return { opened, opens: () => opens, make: makeRuntimeHubs({ open, fold: fakeRuntimeRows, hook: () => () => {}, retryMs: () => 1 }) };
}

const attach = (hubs: Effect.Success<ReturnType<typeof makeRuntimeHubs>>, tap: RuntimeTap) => Effect.gen(function* () {
  const scope = yield* Scope.make();
  yield* hubs.attach("org-1", tap).pipe(Scope.provide(scope));
  return Scope.close(scope, Exit.void);
});

const until = (check: () => void) => Effect.promise(() => vi.waitFor(check, { timeout: 2_000, interval: 5 }));

describe("makeRuntimeHubs", () => {
  // Catches a hub per tab, which opens a session and a stream to the Cluster for every browser tab.
  it.live("shares one stream between an Organization's tabs and closes it when the last one leaves", () =>
    Effect.gen(function* () {
      const fleet = hubsOver([() => streamOf([[container("c1")]], "open")]);
      const hubs = yield* fleet.make;
      const first = tab();
      const detachFirst = yield* attach(hubs, first.tap);
      yield* until(() => expect(first.heard).toContainEqual({ t: "snapshot", keys: ["c1"] }));

      const second = tab();
      const detachSecond = yield* attach(hubs, second.tap);
      assert.deepStrictEqual(second.heard, [{ t: "status", status: "live" }, { t: "snapshot", keys: ["c1"] }]);
      assert.strictEqual(fleet.opens(), 1);

      yield* detachFirst;
      assert.isFalse(fleet.opened[0]?.aborted);
      yield* detachSecond;
      assert.isTrue(fleet.opened[0]?.aborted);
    }).pipe(Effect.scoped),
  );

  // Catches the PLOY-87 verify run's stall: an upstream that ended cleanly left the tab's stream open and silent.
  it.live("says reconnecting when the stream ends cleanly, keeps the rows, and sends only the diff once it is back", () =>
    Effect.gen(function* () {
      const fleet = hubsOver([
        () => streamOf([[container("c1"), container("c2")]], "clean"),
        () => streamOf([[container("c2"), container("c3")]], "open"),
      ]);
      const hubs = yield* fleet.make;
      const { heard, tap } = tab();
      yield* attach(hubs, tap);

      yield* until(() => expect(heard.at(-1)).toEqual({ t: "status", status: "live" }));
      assert.strictEqual(fleet.opens(), 2);
      assert.deepStrictEqual(heard, [
        { t: "status", status: "connecting" },
        { t: "snapshot", keys: ["c1", "c2"] },
        { t: "status", status: "live" },
        { t: "status", status: "reconnecting" },
        { t: "rows", ops: ["del c1", "put c3"] },
        { t: "status", status: "live" },
      ]);
    }).pipe(Effect.scoped),
  );

  it.live("reopens after a failed stream the same way", () =>
    Effect.gen(function* () {
      const fleet = hubsOver([
        () => streamOf([[container("c1")]], Object.assign(new Error("connection reset"), { code: "unavailable" })),
        () => streamOf([[container("c1")]], "open"),
      ]);
      const hubs = yield* fleet.make;
      const { heard, tap } = tab();
      yield* attach(hubs, tap);

      yield* until(() => expect(fleet.opens()).toBe(2));
      yield* until(() => expect(heard.at(-1)).toEqual({ t: "status", status: "live" }));
      assert.notDeepInclude(heard, { t: "close" });
      assert.deepStrictEqual(heard.filter((event) => event.t === "snapshot"), [{ t: "snapshot", keys: ["c1"] }]);
    }).pipe(Effect.scoped),
  );

  it.live("says the Server needs an upgrade when its entry has no runtime rows, and clears what the tab showed", () =>
    Effect.gen(function* () {
      const lacks = Object.assign(new Error("unsupported"), { code: "unsupported", details: { capability: "ployz.runtime.changes.v1" } });
      const fleet = hubsOver([() => streamOf([], lacks)]);
      const hubs = yield* fleet.make;
      const { heard, tap } = tab();
      yield* attach(hubs, tap);

      yield* until(() => expect(heard).toContainEqual({ t: "status", status: "needs_upgrade" }));
    }).pipe(Effect.scoped),
  );

  // Catches a tab left on a Cluster Cloud no longer pairs with, or one whose stream just ends without a word.
  it.live("closes every tab, saying reconnecting first, when the pairing changes", () =>
    Effect.gen(function* () {
      const fleet = hubsOver(
        [() => streamOf([[container("c1")]], "clean")],
        [
          () => ({ status: "connected", generation: "g1", observe: () => {}, session: asTestDouble<PloyzSession>()({
            changes: () => Effect.sync(() => streamOf([[container("c1")]], "clean")),
          }) }),
          () => ({ status: "unreachable", generation: "g2", error: null }),
        ],
      );
      const hubs = yield* fleet.make;
      const { heard, tap } = tab();
      yield* attach(hubs, tap);

      yield* until(() => expect(heard.at(-1)).toEqual({ t: "close" }));
      assert.deepStrictEqual(heard.slice(-2), [{ t: "status", status: "reconnecting" }, { t: "close" }]);
    }).pipe(Effect.scoped),
  );
});

describe("unreachableReason", () => {
  const reasonOf = (cause: unknown) => unreachableReason(new PloyzProviderError({ operation: "connect", cause }));

  it.each([
    { code: "unsupported", message: "This Server runs Ployz 0.2 or a 0.3.0 beta up to beta.6, which this release can't reach through the relay.", details: { management_protocol: "older" } },
    {
      code: "internal",
      message: "A Server's daemon answered, but the 2 connections from the Cluster all failed. Server machine-1, tried last, refused the connection: This Server runs Ployz 0.2 or a 0.3.0 beta up to beta.6, which this release can't reach through the relay.",
      details: null,
    },
  ])("says a Server needs its upgrade over SSH when it speaks the older protocol", (cause) => {
    assert.strictEqual(reasonOf(cause), "older_relay");
  });

  it.each([
    {
      code: "internal",
      message: "Server machine-2's daemon answered, but the connection was refused: Machine 0123 runs Ployz 0.3.2, which can't show which Cluster it belongs to. Upgrade it to 0.3.3 or later over SSH: ployz server upgrade stable SERVER --connect ssh://USER@HOST",
      details: null,
    },
    {
      code: "internal",
      message: "A Server's daemon answered, but the 2 connections from Ployz Cloud all failed. Server machine-2 needs an upgrade: Machine 0123 runs Ployz 0.3.2, which can't show which Cluster it belongs to. Upgrade it to 0.3.3 or later over SSH: ployz server upgrade stable SERVER --connect ssh://USER@HOST",
      details: null,
    },
  ])("says a Server needs its upgrade when its Ployz predates the Sealing Key", (cause) => {
    assert.strictEqual(reasonOf(cause), "predates_sealing");
  });

  it("says a Server that answers without the cluster's key waits for a key holder", () => {
    assert.strictEqual(reasonOf({ code: "internal", message: "Server machine-3's daemon answered, but the connection was refused: Machine 0123 can't show which Cluster it belongs to", details: null }), "awaits_key");
  });

  it.each([
    new Error("dial refused"),
    { code: "internal", message: "certificate expired", details: null },
  ])("says the cluster is unreachable when no Server says why (%#)", (cause) => {
    assert.strictEqual(reasonOf(cause), "cluster_unreachable");
    assert.strictEqual(unreachableReason(null), "cluster_unreachable");
  });
});
