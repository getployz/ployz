import { it } from "@effect/vitest";
import { Effect, Fiber } from "effect";
import { TestClock } from "effect/testing";
import { expect } from "vitest";
import type { ConfigQuery, ConfigStore } from "@ployz/sdk";
import { asTestDouble } from "#/lib/test-double";
import { CloudStore } from "#/modules/config-store/store-sdk.server";
import { InngestClient } from "#/modules/inngest/client";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { Database } from "#/server/database.server";
import { refreshMirrors, type SessionCopies } from "#/modules/volume-copies/mirror-sync/mirror-sync.round.server";
import { clusterShowing } from "#/modules/volume-run/volume-run.test-fixture";

const storeHolding = (volumes: ReadonlyArray<{ readonly id: string; readonly name: string }>) => asTestDouble<CloudStore["Service"]>()({
  open: Effect.succeed(asTestDouble<ConfigStore>()({
    read: async (_organizationId: string, query: ConfigQuery) =>
      query.query === "namespaces" ? { namespaces: [{ namespace: "ns", project: "shop", environment: "production" }] } : { volumes },
  })),
});

const refresh = (store: CloudStore["Service"], runtime: OrganizationRuntime["Service"], observe: SessionCopies) =>
  refreshMirrors("org", null, observe).pipe(
    Effect.provideService(OrganizationRuntime, runtime),
    Effect.provideService(CloudStore, store),
    // The database is not read before the copies come back.
    Effect.provideService(Database, asTestDouble<Database["Service"]>()({})),
    Effect.provideService(InngestClient, asTestDouble<InngestClient["Service"]>()({})),
  );

it.effect("a Cluster that never says which copies it holds refreshes nothing once its 5 seconds are spent", () =>
  Effect.gen(function* () {
    const refreshing = yield* refresh(storeHolding([{ id: "v1", name: "data" }]), clusterShowing(["web-1"]), () => Effect.never).pipe(Effect.forkChild);
    yield* TestClock.adjust("5 seconds");
    expect(yield* Fiber.join(refreshing)).toEqual([]);
  }), 2_000);

it.effect("an organization whose Environments hold no Volume never asks its Cluster", () =>
  Effect.gen(function* () {
    const unasked = asTestDouble<OrganizationRuntime["Service"]>()({ open: () => Effect.die("opened the Cluster") });
    expect(yield* refresh(storeHolding([]), unasked, () => Effect.die("observed the Cluster"))).toEqual([]);
  }));
