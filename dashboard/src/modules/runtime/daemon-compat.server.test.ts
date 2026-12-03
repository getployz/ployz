import { it } from "@effect/vitest";
import { Effect } from "effect";
import { expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { serversLackingEnsure } from "#/modules/runtime/daemon-compat.server";
import { type ConnectedRuntimeClient, OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { PloyzProviderError } from "#/modules/runtime/ployz.server";
import { RuntimeConnectionFailure } from "#/modules/runtime/runtime-connection-errors";
import { withRows } from "#/test/organization-runtime";
import { Database } from "#/server/database.server";

type Server = { readonly name: string; readonly capabilities?: ReadonlyArray<string> };

const answering = (rows: Effect.Effect<unknown, PloyzProviderError | RuntimeConnectionFailure>) => asTestDouble<OrganizationRuntimeService>()(withRows({
  cancel: () => Effect.void,
  open: () => Effect.succeed({ status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({ runtimeRows: () => rows }) }),
}));
const runtime = (machines: readonly Server[], incomplete: readonly object[] = []) => answering(Effect.succeed({
  machines: machines.map(({ name, capabilities }) => ({ machine: { name, runtime: { capabilities } } })),
  incomplete,
}));
const recording = (rows: readonly { readonly name: string | null }[]) => asTestDouble<Database["Service"]>()({
  drizzle: { select: () => ({ from: () => ({ where: () => ({ limit: () => Effect.succeed(rows) }) }) }) },
});
const lacking = (service: OrganizationRuntimeService, recorded = recording([])) => serversLackingEnsure("org").pipe(
  Effect.provideService(OrganizationRuntime, service),
  Effect.provideService(Database, recorded),
);

it.effect("names the Servers that can't ensure Containers among 250, and attempts the ones whose record lists nothing", () => Effect.gen(function* () {
  const servers = Array.from({ length: 250 }, (_, index): Server => ({ name: `web-${index}`, capabilities: ["ployz.container.ensure.v1"] }));
  expect(yield* lacking(runtime([...servers, { name: "beta", capabilities: ["ployz.volume.v1"] }, { name: "gamma" }])))
    .toEqual({ checked: true, lacking: ["beta"] });
}));

it.effect("names none when the Organization has no Cluster", () => Effect.gen(function* () {
  const none = asTestDouble<OrganizationRuntimeService>()(withRows({ cancel: () => Effect.void, open: () => Effect.succeed({ status: "no_connection" as const }) }));
  expect(yield* lacking(none)).toEqual({ checked: true, lacking: [] });
}));

it.effect("says it couldn't check when the Cluster didn't answer, or answered without every Server's record", () => Effect.gen(function* () {
  const unreachable = asTestDouble<OrganizationRuntimeService>()(withRows({ cancel: () => Effect.void, open: () => Effect.succeed({ status: "unreachable" as const, error: null }) }));
  expect(yield* lacking(unreachable)).toEqual({ checked: false });
  expect(yield* lacking(answering(Effect.fail(new PloyzProviderError({ operation: "runtime rows", cause: new Error("timed out") }))))).toEqual({ checked: false });
  expect(yield* lacking(answering(Effect.fail(new RuntimeConnectionFailure({ cause: new Error("Runtime rows timed out"), waitable: true })))))
    .toEqual({ checked: false });
  expect(yield* lacking(runtime([{ name: "alpha", capabilities: ["ployz.container.ensure.v1"] }], [{ kind: "machine", key: "m-2" }])))
    .toEqual({ checked: false });
}));

const refusingRows = asTestDouble<OrganizationRuntimeService>()(withRows({
  cancel: () => Effect.void,
  open: () => Effect.succeed({ status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({
    runtimeRows: () => Effect.fail(new RuntimeConnectionFailure({
      cause: { code: "unsupported", details: { capability: "ployz.runtime.changes.v1", target: "d19175c00c5b4a3ea374796bbf77d57a" } },
    })),
  }) }),
}));

it.effect("names the entry Server when it predates the runtime rows stream, rather than asking to try again", () => Effect.gen(function* () {
  const named = yield* lacking(refusingRows, recording([{ name: "fsn-1" }]));
  expect(named).toEqual({ checked: true, lacking: ["fsn-1"] });
  const unnamed = yield* lacking(refusingRows);
  expect(unnamed).toEqual({ checked: true, lacking: ["one of your servers"] });
}));
