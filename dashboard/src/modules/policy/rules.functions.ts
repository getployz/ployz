import { createServerFn } from "@tanstack/react-start";
import { Effect, Schema } from "effect";
import { environmentNamed } from "#/modules/identity/organization-token.server";
import { KINDS, RULE_ACTIONS } from "#/modules/policy/decide";
import { listAllRules, removeRule, setRule } from "#/modules/policy/rules.server";
import { callerMiddleware, OrganizationSlugInput, runActor } from "#/server/tanstack";

export const listRulesServerFn = createServerFn({ method: "GET" })
  .middleware([callerMiddleware(OrganizationSlugInput)])
  .handler(({ context }) => runActor(context, listAllRules(context.caller.organization.id)));

export const setRuleServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(Schema.Struct({
    organizationSlug: Schema.NonEmptyString,
    effect: Schema.Literals(["allow", "ask", "deny"]),
    action: Schema.Literals(RULE_ACTIONS),
    place: Schema.NullOr(Schema.Struct({ project: Schema.NonEmptyString, environment: Schema.NonEmptyString })),
    kind: Schema.NullOr(Schema.Literals(KINDS)),
  }))])
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const environment = data.place === null ? null : yield* environmentNamed(context.caller.organization.id, data.place.environment, data.place.project);
    return yield* setRule(context.caller, { effect: data.effect, action: data.action, environment: environment?.id ?? null, kind: data.kind });
  })));

export const removeRuleServerFn = createServerFn({ method: "POST" })
  .middleware([callerMiddleware(Schema.Struct({ organizationSlug: Schema.NonEmptyString, id: Schema.NonEmptyString }))])
  .handler(({ context, data }) => runActor(context, removeRule(context.caller, data.id)));
