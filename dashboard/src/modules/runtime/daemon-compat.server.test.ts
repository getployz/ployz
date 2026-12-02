import { it } from "@effect/vitest";
import { Effect } from "effect";
import { expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { serversLackingEnsure } from "#/modules/runtime/daemon-compat.server";
import { type ConnectedRuntimeClient, OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { PloyzProviderError } from "#/modules/runtime/ployz.server";
import { withRows } from "#/test/organization-runtime";

type Server = { readonly name: string; readonly capabilities?: ReadonlyArray<string> };

const answering = (rows: Effect.Effect<unknown, PloyzProviderError>) => asTestDouble<OrganizationRuntimeService>()(withRows({
  cancel: () => Effect.void,
  open: () => Effect.succeed({ status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({ runtimeRows: () => rows }) }),
}));
const runtime = (machines: readonly Server[], incomplete: readonly object[] = []) => answering(Effect.succeed({
  machines: machines.map(({ name, capabilities }) => ({ machine: { name, runtime: { capabilities } } })),
  incomplete,
}));
const lacking = (service: OrganizationRuntimeService) => serversLackingEnsure("org").pipe(Effect.provideService(OrganizationRuntime, service));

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
  expect(yield* lacking(runtime([{ name: "alpha", capabilities: ["ployz.container.ensure.v1"] }], [{ kind: "machine", key: "m-2" }])))
    .toEqual({ checked: false });
}));
