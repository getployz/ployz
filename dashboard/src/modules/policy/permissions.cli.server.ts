import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { Uuid } from "#/lib/schema";
import { type CliRoutes, missingRefusal } from "#/modules/commands/cli-call.server";
import { tokenActor } from "#/modules/identity/organization-token.server";
import { hasApprover } from "#/modules/operations/gate.server";
import type { OrganizationAsks, Who } from "#/modules/policy/decide";
import { ACTIONS, effective, isAction, type Where } from "#/modules/policy/effective";
import { Validation } from "#/server/public-error";

/** `ployz permissions`: what the Caller, or someone it may inspect, gets for each action, and the rule that decides it. */
export const permissionsCliRoutes = {
  "GET permissions": ({ caller, request }) =>
    Effect.gen(function* () {
      const query = new URL(request.url).searchParams;
      const asked = query.get("action");
      if (asked !== null && !isAction(asked)) {
        return yield* new Validation({ message: `No action named ${asked}. \`ployz permissions\` lists them.`, userFacing: true });
      }
      const as = query.get("as");
      const byToken = as !== null && as !== "agent";
      const token = byToken && Schema.is(Uuid)(as) ? yield* tokenActor(caller, as) : null;
      if (byToken && token === null) return missingRefusal("No token by that ID that you can see; Organization → Tokens lists them.");
      if (token?.expired === true) return yield* new Validation({ message: `Token ${token.name} has expired, so it can't do anything.`, userFacing: true });
      const who: Who & { readonly name?: string } = token ?? (as === "agent" ? { ...caller, via: "agent" } : caller);
      if (query.get("env") !== null || query.get("project") !== null) {
        return yield* new Validation({ message: "Cloud no longer knows your Environments. Leave out --env and --project.", userFacing: true });
      }
      const where: Where = {
        lands: undefined,
        approver: yield* hasApprover(caller.organization.id),
        asks: shownAsks(ASKS),
      };
      return {
        as: { kind: token !== null ? "token" : who.via === "agent" ? "agent" : "you", name: who.name ?? null, role: who.role, via: who.via ?? caller.via },
        environment: null,
        organization: shownAsks(ASKS),
        rules: (asked === null ? ACTIONS : [asked]).map((action) => effective(who, action, where)),
      };
    }),
  "GET organization-asks": () => Effect.succeed(shownAsks(ASKS)),
} satisfies CliRoutes;

/** Every ask is on: no setting turns one off now. */
const ASKS: OrganizationAsks = { serverRemovals: "ask", agentDeploys: "ask", destructiveDeploys: "ask" };

const shownAsks = (organization: OrganizationAsks) => ({
  agent_deploys: organization.agentDeploys,
  destructive_deploys: organization.destructiveDeploys,
  server_removals: organization.serverRemovals,
});
