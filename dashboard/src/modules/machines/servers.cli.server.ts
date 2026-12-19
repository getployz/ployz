import { Effect, Schema } from "effect";
import type { Caller } from "#/modules/identity/actor";
import { dropDepartedRow } from "#/modules/machines/departed-servers.server";
import { checkForgetServers, forgetServers, forgetServersAsked } from "#/modules/machines/forget-servers.server";
import { provideServerAccess } from "#/modules/machines/server-access.server";
import { readServersBeingAdded } from "#/modules/machines/add-server/setup-failure.server";
import { refusedFor } from "#/modules/operations/gate.server";
import { OPERATIONS } from "#/modules/operations/operations";
import { decodeBody, gated, noSuchServer, serverIdOf, type CliRoutes } from "#/modules/commands/cli-call.server";
import { cliRefusalResponse } from "#/server/public-error";

const ForgetServers = Schema.Struct({ organization: Schema.String });
const ServerAccessAsk = Schema.NullOr(Schema.Struct({ check_holders: Schema.optional(Schema.Boolean), entry: Schema.optional(Schema.Boolean) }));

const forgetter = (caller: Caller) => ({ userId: caller.userId, credential: caller.credential, organizationId: caller.organization.id });

/** Forgetting Servers Cloud manages, reading the ones being added, and access to them. */
export const serversCliRoutes = {
  "POST servers/:id/departed": ({ caller, id }) =>
    Effect.gen(function* () {
      const machineId = serverIdOf(id);
      if (machineId === null) return noSuchServer();
      const refusal = refusedFor(caller, OPERATIONS["server.forget"].requires, "organization");
      if (refusal !== null) return cliRefusalResponse(refusal.refusal);
      return yield* dropDepartedRow(caller.organization.id, machineId);
    }),
  "GET server-adds": ({ caller }) =>
    Effect.gen(function* () {
      const refusal = refusedFor(caller, "servers:read", "organization");
      if (refusal !== null) return cliRefusalResponse(refusal.refusal);
      return { adding: yield* readServersBeingAdded(caller.organization.id) };
    }),
  "GET forget-servers": ({ caller }) =>
    Effect.gen(function* () {
      const checked = yield* checkForgetServers(forgetter(caller));
      return checked.ok ? { organization: caller.organization.slug, ...checked.value } : cliRefusalResponse(checked.refusal);
    }),
  "POST forget-servers": ({ caller, request }) =>
    Effect.gen(function* () {
      const input = yield* decodeBody(ForgetServers, request, "Forgetting the Servers takes the Organization's slug.");
      if (input.organization !== caller.organization.slug) {
        return cliRefusalResponse({
          code: "invalid_argument",
          message: `This credential acts in Organization ${caller.organization.slug}, not ${input.organization}. No changes made.`,
          details: { next: `ployz org use ${input.organization}` },
        });
      }
      const forgotten = yield* forgetServers(forgetter(caller), (checked) => gated(caller, request)(forgetServersAsked(caller.organization, checked)));
      return forgotten.ok ? { organization: caller.organization.slug, ...forgotten.value } : cliRefusalResponse(forgotten.refusal);
    }),
  "POST server-access": ({ caller, request }) =>
    Effect.gen(function* () {
      const ask = yield* decodeBody(ServerAccessAsk, request, "Server access takes no body, or check_holders and entry.");
      const access = yield* provideServerAccess(caller, { checkHolders: ask?.check_holders === true, entry: ask?.entry === true });
      return access.ok ? access.value : cliRefusalResponse(access.refusal);
    }),
} satisfies CliRoutes;
