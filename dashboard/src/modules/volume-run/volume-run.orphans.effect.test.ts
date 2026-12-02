import type { ConfigStore, NodeStatus } from "@ployz/sdk";
import { assert, it } from "@effect/vitest";
import { Effect } from "effect";
import { asTestDouble } from "#/lib/test-double";
import { CloudStore } from "#/modules/config-store/store-sdk.server";
import { RpcError } from "#/modules/runtime/ployz.server";
import { scansForOrphansNow } from "#/modules/volume-run/volume-run.orphans.server";

const volume = (outcome: NodeStatus) => ({ type: "volume", id: "vol-a", name: "data", outcome, rows: [] });
const service = (outcome: NodeStatus) => ({ type: "service", id: "svc-a", name: "web", outcome, rows: [] });

const removedVolume = (nodes: readonly object[] | null) => scansForOrphansNow("org", "dep", false).pipe(
  Effect.provideService(CloudStore, {
    open: Effect.succeed(asTestDouble<ConfigStore>()({
      read: async () => {
        if (nodes === null) throw new RpcError({ code: "unavailable", message: "The Config Store did not answer in time", details: null });
        return { nodes };
      },
    })),
  }),
);

it.effect("an applied Deployment that removed a Volume may have orphaned its mirrors", () => Effect.gen(function* () {
  assert.isTrue(yield* removedVolume([service("deployed"), volume("removed")]));
}));

it.effect("one that removed its Environment scans without reading a record its sweep may have purged", () => Effect.gen(function* () {
  assert.isTrue(yield* scansForOrphansNow("org", "dep", true).pipe(Effect.provideService(CloudStore, { open: Effect.die("read") })));
}));

it.effect("one that kept its Volumes, or whose record didn't read, leaves the look to the hourly sweep", () => Effect.gen(function* () {
  for (const nodes of [[service("deployed")], [service("removed"), volume("deployed")], [volume("unchanged")], [volume("not_attempted")], null]) {
    assert.isFalse(yield* removedVolume(nodes));
  }
}));
