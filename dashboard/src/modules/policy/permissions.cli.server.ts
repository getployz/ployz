import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { Uuid } from "#/lib/schema";
import { type CliRoutes, decodeBody, missingRefusal } from "#/modules/commands/cli-call.server";
import { environmentNamed, tokenActor } from "#/modules/identity/organization-token.server";
import { hasApprover } from "#/modules/operations/gate.server";
import { KINDS, RULE_ACTIONS, type Who } from "#/modules/policy/decide";
import { protect } from "#/modules/policy/protection.server";
import { listRules, organizationRules, removeRule, setRule } from "#/modules/policy/rules.server";
import { ACTIONS, effective, isAction, type Where } from "#/modules/policy/effective";
import { Validation } from "#/server/public-error";

const Name = Schema.String.check(Schema.isMaxLength(253));

const NewRule = Schema.Union([
  Schema.Struct({
    effect: Schema.Literals(["allow", "ask", "deny"]),
    action: Schema.Literals(RULE_ACTIONS),
    env: Schema.optional(Schema.NullOr(Name)),
    project: Schema.optional(Schema.NullOr(Name)),
    kind: Schema.optional(Schema.NullOr(Schema.Literals(KINDS))),
  }),
  Schema.Struct({ effect: Schema.Literal("protect"), env: Name, project: Schema.optional(Schema.NullOr(Name)) }),
]);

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
      if (byToken && token === null) return missingRefusal("No token by that ID that you can see; `ployz token ls` lists them.");
      if (token?.expired === true) return yield* new Validation({ message: `Token ${token.name} has expired, so it can't do anything.`, userFacing: true });
      const who: Who & { readonly name?: string } = token ?? (as === "agent" ? { ...caller, via: "agent" } : caller);
      const env = query.get("env");
      const project = query.get("project") ?? undefined;
      if (env === null && project !== undefined) return yield* new Validation({ message: "Pass --env with --project.", userFacing: true });
      const environment = env === null ? null : yield* environmentNamed(caller.organization.id, env, project);
      const where: Where = {
        lands: environment === null ? undefined : { environment: environment.id },
        protected: environment?.protected ?? false,
        approver: yield* hasApprover(caller.organization.id),
        rules: yield* organizationRules(caller.organization.id),
      };
      return {
        as: { kind: token !== null ? "token" : who.via === "agent" ? "agent" : "you", name: who.name ?? null, role: who.role, via: who.via ?? caller.via },
        environment: environment === null ? null : { place: environment.place, protected: environment.protected },
        rules: (asked === null ? ACTIONS : [asked]).map((action) => effective(who, action, where)),
        organization_rules: (yield* listRules(caller.organization.id)).map(({ id, effect, action, place, kind, setBy, setAt }) =>
          ({ id, effect, action, place, kind, set_by: setBy, set_at: setAt })),
      };
    }),
  "POST permissions": ({ caller, request }) =>
    Effect.gen(function* () {
      const input = yield* decodeBody(NewRule, request, `A rule names one of ${RULE_ACTIONS.join(", ")}, and optionally an environment and full, agent or ci; protect names an environment. No changes made.`);
      const project = input.project ?? undefined;
      if (input.effect === "protect") {
        const environment = yield* environmentNamed(caller.organization.id, input.env, project);
        const set = yield* protect(caller, environment.id);
        return { rule: { id: set.id, effect: input.effect, action: null, place: environment.place, kind: null } };
      }
      const env = input.env ?? undefined;
      if (project !== undefined && env === undefined) return yield* new Validation({ message: "Pass --env with --project.", userFacing: true });
      const environment = env === undefined ? null : yield* environmentNamed(caller.organization.id, env, project);
      const set = yield* setRule(caller, { effect: input.effect, action: input.action, environment: environment?.id ?? null, kind: input.kind ?? null });
      return { rule: { id: set.id, effect: input.effect, action: input.action, place: environment?.place ?? null, kind: input.kind ?? null } };
    }),
  "DELETE permissions/:id": ({ caller, id }) =>
    Effect.gen(function* () {
      const removed = Schema.is(Uuid)(id) && (yield* removeRule(caller, id));
      return removed ? { removed: id } : missingRefusal("No rule by that ID; `ployz permissions` lists them.");
    }),
} satisfies CliRoutes;
