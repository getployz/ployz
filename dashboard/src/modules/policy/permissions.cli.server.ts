import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { Uuid } from "#/lib/schema";
import { type CliRoutes, missingRefusal } from "#/modules/commands/cli-call.server";
import { environmentNamed, tokenActor } from "#/modules/identity/organization-token.server";
import { hasApprover } from "#/modules/operations/gate.server";
import type { OrganizationAsks, Who } from "#/modules/policy/decide";
import { organizationAsksOf, resolveAsks } from "#/modules/policy/asks.server";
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
      const env = query.get("env");
      const project = query.get("project") ?? undefined;
      if (env === null && project !== undefined) return yield* new Validation({ message: "Pass --env with --project.", userFacing: true });
      const environment = env === null ? null : yield* environmentNamed(caller.organization.id, env, project);
      const organization = yield* organizationAsksOf(caller.organization.id);
      const where: Where = {
        lands: environment === null ? undefined : { environment: environment.id },
        approver: yield* hasApprover(caller.organization.id),
        asks: { ...resolveAsks(organization, environment?.asks), server_removals: organization.serverRemovals },
      };
      return {
        as: { kind: token !== null ? "token" : who.via === "agent" ? "agent" : "you", name: who.name ?? null, role: who.role, via: who.via ?? caller.via },
        environment: environment === null ? null : { place: environment.place, asks: environment.asks },
        organization: shownAsks(organization),
        rules: (asked === null ? ACTIONS : [asked]).map((action) => effective(who, action, where)),
      };
    }),
  "GET organization-asks": ({ caller }) => organizationAsksOf(caller.organization.id).pipe(Effect.map(shownAsks)),
} satisfies CliRoutes;

const shownAsks = (organization: OrganizationAsks) => ({
  agent_deploys: organization.agentDeploys,
  destructive_deploys: organization.destructiveDeploys,
  server_removals: organization.serverRemovals,
});
