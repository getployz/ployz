import { assert, it } from "@effect/vitest";
import { Effect, Exit } from "effect";
import { asTestDouble } from "#/lib/test-double";
import { refuseBehindCluster } from "#/modules/machines/enrollment.server";
import { type ConnectedRuntimeClient, OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";

const runningAt = (...releases: string[]) => asTestDouble<OrganizationRuntimeService>()({
  cancel: () => Effect.void,
  open: () => Effect.succeed({
    status: "connected" as const,
    connected: asTestDouble<ConnectedRuntimeClient>()({
      watchFirstFrame: () => Effect.succeed({ machines: releases.map((release) => ({ machine: { runtime: { daemon_version: release } } })) }) as never,
    }),
  }),
});

const refused = (installs: string, ...releases: string[]) =>
  refuseBehindCluster("org", installs).pipe(Effect.provideService(OrganizationRuntime, runningAt(...releases)), Effect.exit);

it.effect("the dashboard's line refuses a release older than the newest Server, and nothing else", () =>
  Effect.gen(function* () {
    const behind = yield* refused("0.4.0-beta.3", "0.4.0-beta.3", "0.4.0-beta.10");
    assert.isTrue(Exit.isFailure(behind));
    assert.include(String(Exit.isFailure(behind) ? behind.cause : ""), "Your Servers run Ployz 0.4.0-beta.10");
    for (const releases of [["0.4.0-beta.3"], ["0.3.19", "0.4.0-beta.2"], ["", "dev"], []]) {
      assert.isTrue(Exit.isSuccess(yield* refused("0.4.0-beta.3", ...releases)), releases.join(","));
    }
  }));

it.effect("a Cluster Cloud can't reach refuses nothing", () =>
  Effect.gen(function* () {
    const unreachable = asTestDouble<OrganizationRuntimeService>()({ cancel: () => Effect.void, open: () => Effect.succeed({ status: "no_connection" as const }) });
    const exit = yield* refuseBehindCluster("org", "0.4.0-beta.3").pipe(Effect.provideService(OrganizationRuntime, unreachable), Effect.exit);
    assert.isTrue(Exit.isSuccess(exit));
  }));
