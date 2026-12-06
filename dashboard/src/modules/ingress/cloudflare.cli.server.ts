import { Effect, Redacted } from "effect";
import type { Caller } from "#/modules/identity/actor";
import { listCloudflareZoneNames, setUpCloudflare } from "#/modules/ingress/cloudflare.setup.server";
import { ListCloudflareZones, SetUpCloudflare } from "#/modules/operations/cli-wire";
import { decide, denied, kindOf } from "#/modules/policy/decide";
import { decodeBody, type CliRoutes } from "#/modules/commands/cli-call.server";
import { cliRefusalResponse } from "#/server/public-error";

const UNREADABLE_SETUP = "Send the Cloudflare API token, and the zone as a domain name such as example.com. No changes made.";

const signedInOperator = (caller: Caller) => {
  if (kindOf(caller) !== "full") {
    return cliRefusalResponse({ code: "forbidden", message: "Only a person signed in as themselves sets Cloudflare up. No changes made.", details: { next: "ployz login" } });
  }
  const lacking = denied(decide(caller, "servers:operate"));
  return lacking === null ? null : cliRefusalResponse({ code: "forbidden", message: lacking, details: null });
};

export const cloudflareCliRoutes = {
  "POST cloudflare-zones": ({ caller, request }) =>
    Effect.gen(function* () {
      const refused = signedInOperator(caller);
      if (refused !== null) return refused;
      const { token } = yield* decodeBody(ListCloudflareZones, request, UNREADABLE_SETUP);
      return { zones: yield* listCloudflareZoneNames(Redacted.make(token)) };
    }),
  "POST cloudflare-setup": ({ caller, request }) =>
    Effect.gen(function* () {
      const refused = signedInOperator(caller);
      if (refused !== null) return refused;
      const { token, zone } = yield* decodeBody(SetUpCloudflare, request, UNREADABLE_SETUP);
      const set = yield* setUpCloudflare(caller.organization.id, { token: Redacted.make(token), zone });
      return { zone: set.zone, tunnel: set.tunnelName, switch_started: set.switching };
    }),
} satisfies CliRoutes;
