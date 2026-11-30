import "@tanstack/react-start/server-only";
import type { ConfigCommand } from "@ployz/sdk";
import { and, asc, eq, isNull } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { refusal, type StoreRefusal } from "#/lib/refusal";
import { cloudStore, storeTry } from "#/modules/config-store/store-sdk.server";
import { commandEnvironment } from "#/modules/config-store/store.contract";
import type { Caller } from "#/modules/identity/actor";
import { placesOf } from "#/modules/config-store/environment-places.server";
import { user } from "#/modules/identity/tables";
import { ASKABLE, decide, KINDS, RULE_ACTIONS, type Decision, type Kind, kindOf, type OrganizationRule, type Place, type RuleAction, storeChange, type Who } from "#/modules/policy/decide";
import { organizationPolicy } from "#/modules/policy/tables";
import { Database } from "#/server/database.server";
import { Forbidden, Validation } from "#/server/public-error";
import { RequestScope } from "#/server/request-scope.server";

/** A stored rule `decide` can weigh. The table's checks hold effect and kind; an action a later Ployz dropped is left out. */
const isStored = Schema.is(Schema.Struct({
  id: Schema.String,
  effect: Schema.Literals(["allow", "ask", "deny"]),
  action: Schema.Literals(RULE_ACTIONS),
  environment: Schema.NullOr(Schema.String),
  kind: Schema.NullOr(Schema.Literals(KINDS)),
}));

/** The Organization's rules, read once per request. */
export const organizationRules = (organizationId: string) => Effect.flatMap(RequestScope, (scope) => scope.once(
  `organization-rules\n${organizationId}`,
  Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const rows = yield* drizzle
      .select({ id: organizationPolicy.id, effect: organizationPolicy.effect, action: organizationPolicy.action, environment: organizationPolicy.environmentId, kind: organizationPolicy.kind })
      .from(organizationPolicy)
      .where(eq(organizationPolicy.organizationId, organizationId));
    return rows.filter(isStored);
  }).pipe(Effect.orDie),
));

/** Whether any rule could hold for `caller` and `action`, wherever it lands: when none can, nothing needs the Environment's ID. */
const mayHold = (rules: ReadonlyArray<OrganizationRule>, who: Who, action: RuleAction) => {
  const kind = kindOf(who);
  return rules.some((rule) => rule.action === action && (rule.kind === null || rule.kind === kind));
};

/** The Environment a Store change lands in, by its reference: a Sync's destination, a removal's Environment, or the command's. */
const landsIn = (command: ConfigCommand) => {
  if (command.command === "sync") return command.into;
  if (command.command === "remove") return command.environment === undefined || command.environment === null ? null : { project: command.project, environment: command.environment };
  return commandEnvironment(command);
};

/**
 * What `who`'s Store `command` gets once the Organization's rules are weighed, with `facts` about where it lands; null
 * for a write that is no change. The Environment's ID is read only when a rule could hold.
 */
export const changeDecision = Effect.fn("Policy.changeDecision")(function* (organizationId: string, who: Who, command: ConfigCommand, facts: Omit<Place, "rules" | "lands"> = {}) {
  const change = storeChange(command);
  if (change === null) return null;
  const rules = yield* organizationRules(organizationId);
  const ref = mayHold(rules, who, change) ? landsIn(command) : null;
  const store = yield* cloudStore;
  const place = ref === null ? null : yield* storeTry(() => store.read(organizationId, { query: "namespace", environment: ref })).pipe(
    Effect.map((found) => found.environment.id),
    Effect.catchTag("StoreRefused", () => Effect.succeed(null)),
  );
  return decide(who, change, { ...facts, rules, ...(place !== null && { lands: { environment: place } }) });
});

/** The refusal an Organization rule's deny answers, or null when no Organization rule refuses. */
export const ruleRefusal = (decision: Decision | null): StoreRefusal | null =>
  decision?.effect === "deny" && decision.rule.source === "organization"
    ? refusal("forbidden", decision.reason, { rule: decision.rule })
    : null;

/**
 * A rule as `ployz permissions` and Settings show it: where it holds as PROJECT/ENV (null for every Environment, and
 * `removed` once its Environment is gone), who set it, and when.
 */
export type ListedRule = OrganizationRule & { readonly place: string | null; readonly setBy: string | null; readonly setAt: string };

export const listRules = Effect.fn("Policy.list")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle
    .select({
      id: organizationPolicy.id, effect: organizationPolicy.effect, action: organizationPolicy.action, environment: organizationPolicy.environmentId,
      kind: organizationPolicy.kind, setBy: user.email, setAt: organizationPolicy.createdAt,
    })
    .from(organizationPolicy)
    .leftJoin(user, eq(user.id, organizationPolicy.createdByUserId))
    .where(eq(organizationPolicy.organizationId, organizationId))
    .orderBy(asc(organizationPolicy.action), asc(organizationPolicy.createdAt));
  const places = yield* placesOf(organizationId, rows.flatMap((row) => row.environment === null ? [] : [row.environment]));
  return rows.flatMap((row): ListedRule[] => isStored(row) ? [{
    ...row,
    place: row.environment === null ? null : places.get(row.environment) ?? "removed",
    setAt: row.setAt.toISOString(),
  }] : []);
});

/**
 * Refuses unless `caller` is an owner or admin acting as themselves: an agent or a token never changes the rules that
 * bind it.
 */
const mayChangeRules = (caller: Caller) => Effect.gen(function* () {
  if (kindOf(caller) !== "full") return yield* new Forbidden({ message: "Only a person changes the Organization's rules, not an agent or a token.", userFacing: true });
  const lacking = decide({ ...caller, support: null }, "org:settings");
  if (lacking.effect === "deny") return yield* new Forbidden({ message: "Only an owner or admin changes the Organization's rules.", userFacing: true });
});

export type SetRule = { readonly effect: OrganizationRule["effect"]; readonly action: RuleAction; readonly environment: string | null; readonly kind: Kind | null };

/** Set `rule`, replacing any rule for the same action, place and kind. */
export const setRule = Effect.fn("Policy.set")(function* (caller: Caller, rule: SetRule) {
  yield* mayChangeRules(caller);
  if (rule.effect === "ask" && !ASKABLE.includes(rule.action)) {
    return yield* new Validation({ message: `Ployz can't hold a ${rule.action} for a person yet. Use allow or deny.`, userFacing: true });
  }
  const database = yield* Database;
  const slot = and(
    eq(organizationPolicy.organizationId, caller.organization.id),
    eq(organizationPolicy.action, rule.action),
    rule.environment === null ? isNull(organizationPolicy.environmentId) : eq(organizationPolicy.environmentId, rule.environment),
    rule.kind === null ? isNull(organizationPolicy.kind) : eq(organizationPolicy.kind, rule.kind),
  );
  const row = yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.delete(organizationPolicy).where(slot);
    const [inserted] = yield* drizzle.insert(organizationPolicy)
      .values({ organizationId: caller.organization.id, effect: rule.effect, action: rule.action, environmentId: rule.environment, kind: rule.kind, createdByUserId: caller.userId })
      .returning({ id: organizationPolicy.id });
    return inserted;
  }));
  return { id: row?.id ?? (yield* Effect.die("an upsert returned no row")) };
});

/** Remove rule `id`; false when the Organization has no such rule. */
export const removeRule = Effect.fn("Policy.remove")(function* (caller: Caller, id: string) {
  yield* mayChangeRules(caller);
  const { drizzle } = yield* Database;
  const removed = yield* drizzle.delete(organizationPolicy)
    .where(and(eq(organizationPolicy.organizationId, caller.organization.id), eq(organizationPolicy.id, id)))
    .returning({ id: organizationPolicy.id });
  return removed.length > 0;
});
