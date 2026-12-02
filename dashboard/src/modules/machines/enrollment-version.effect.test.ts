import { assert, it } from "@effect/vitest";
import { Effect } from "effect";
import { asTestDouble } from "#/lib/test-double";
import { refuseBehindCluster } from "#/modules/machines/enrollment.server";
import { Conflict } from "#/server/public-error";
import { type ConnectedRuntimeClient, OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { withRows } from "#/test/organization-runtime";

const runningAt = (...releases: string[]) => asTestDouble<OrganizationRuntimeService>()(withRows({
  cancel: () => Effect.void,
  open: () => Effect.succeed({
    status: "connected" as const,
    connected: asTestDouble<ConnectedRuntimeClient>()({
      listMachines: () => Effect.succeed({ machines: releases.map((release) => ({ machine: { runtime: { daemon_version: release } } })) }) as never,
    }),
  }),
}));

const check = (installs: string, ...releases: string[]) =>
  refuseBehindCluster("org", installs).pipe(Effect.provideService(OrganizationRuntime, runningAt(...releases)));

it.effect("the dashboard's line refuses a release older than the newest Server, and nothing else", () =>
  Effect.gen(function* () {
    const behind = yield* Effect.flip(check("0.4.0-beta.3", "0.4.0-beta.3", "0.4.0-beta.10"));
    assert.instanceOf(behind, Conflict);
    assert.include(behind.message, "Your Servers run Ployz 0.4.0-beta.10");
    for (const releases of [["0.4.0-beta.3"], ["0.3.19", "0.4.0-beta.2"], ["", "dev"], []]) {
      yield* check("0.4.0-beta.3", ...releases);
    }
  }));

it.effect("a Cluster Cloud can't reach refuses nothing", () =>
  Effect.gen(function* () {
    const unreachable = asTestDouble<OrganizationRuntimeService>()(withRows({ cancel: () => Effect.void, open: () => Effect.succeed({ status: "no_connection" as const }) }));
    yield* refuseBehindCluster("org", "0.4.0-beta.3").pipe(Effect.provideService(OrganizationRuntime, unreachable));
  }));
