import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { shipNewest } from "#/modules/agent/ship-tools.server";
import type { CliCall, CliRoutes } from "#/modules/commands/cli-call.server";
import { parseNamespace } from "#/modules/drafts/drafts.server";
import { readServiceShip } from "#/modules/driver/branch-ship.server";
import type { ServiceRef } from "#/modules/driver/tables";
import { requireAccessById } from "#/modules/organization/access.server";
import { landsIn } from "#/modules/policy/decide";
import { decodeSearch } from "#/server/api-route";
import { cliRefusalResponse, Validation } from "#/server/public-error";

const Ships = Schema.Struct({ service: Schema.NonEmptyString });

const serviceOf = (call: CliCall) => Effect.gen(function* () {
  const { service } = yield* decodeSearch(Ships, call.request, new Validation({ message: "Name the Service as ?service=.", userFacing: true }));
  return { namespace: yield* parseNamespace(call.id ?? ""), service };
});

const shipping = Effect.fn("Ships.read")(function* (organizationId: string, asked: ServiceRef) {
  const ship = yield* readServiceShip(organizationId, asked);
  return ship === null ? { state: "unknown", commit: null, reason: null } : { state: ship.state, commit: ship.commit, reason: ship.reason };
});

/** `/api/cli/ships/:namespace?service=`: build and deploy the newest commit of a Service's branch, and how that goes. */
export const shipsCliRoutes = {
  "POST ships/:id": (call) => Effect.gen(function* () {
    const asked = yield* serviceOf(call);
    const refused = yield* shipNewest(call.caller, asked);
    if (refused !== null && !refused.ok) return cliRefusalResponse({ ...refused.refusal, details: refused.refusal.details ?? null });
    return yield* shipping(call.caller.organization.id, asked);
  }),
  "GET ships/:id": (call) => Effect.gen(function* () {
    const asked = yield* serviceOf(call);
    yield* requireAccessById(call.caller, call.caller.organization.id, "servers:read", landsIn(asked.namespace));
    return yield* shipping(call.caller.organization.id, asked);
  }),
} satisfies CliRoutes;
