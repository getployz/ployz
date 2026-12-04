import "@tanstack/react-start/server-only";
import type { ConfigCommand, EnvironmentRef } from "@ployz/sdk";
import { and, asc, eq, isNull } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { refusal, type StoreRefusal } from "#/lib/refusal";
import { cloudStore, storeTry } from "#/modules/config-store/store-sdk.server";
import { commandEnvironment } from "#/modules/config-store/store.contract";
import type { Caller } from "#/modules/identity/actor";
import { placesOf, protectedPlaces } from "#/modules/config-store/environment-places.server";
import { organizationToken, user } from "#/modules/identity/tables";
import { member } from "#/modules/organization/tables";

import { ASKABLE, decide, roleCanProtect, KINDS, RULE_ACTIONS, type Decision, type Kind, kindOf, type OrganizationRule, type Place, type RuleAction, storeChange, type Who } from "#/modules/policy/decide";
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
  token: Schema.NullOr(Schema.String),
}));

const ruleColumns = {
  id: organizationPolicy.id, effect: organizationPolicy.effect, action: organizationPolicy.action, environment: organizationPolicy.environmentId,
  kind: organizationPolicy.kind, token: organizationPolicy.tokenId, setterRole: member.role,
};

const setter = (organizationId: string) =>
  and(eq(member.userId, organizationPolicy.createdByUserId), eq(member.organizationId, organizationId));

/** The Organization's rules, read once per request. */
export const organizationRules = (organizationId: string) => Effect.flatMap(RequestScope, (scope) => scope.once(
  `organization-rules\n${organizationId}`,
  Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const rows = yield* drizzle
      .select(ruleColumns)
      .from(organizationPolicy)
      .leftJoin(member, setter(organizationId))
      .where(eq(organizationPolicy.organizationId, organizationId));
    return rows.flatMap(({ setterRole, ...row }): OrganizationRule[] => isStored(row) ? [{ ...row, setterProtects: roleCanProtect(setterRole) }] : []);
  }).pipe(Effect.orDie),
));

const NO_REF = { project: null, environment: null };

/**
 * The Environments a Store change lands in, by ID and whether each is Protected: a Sync's destination, a Retry's or a
 * Cancel's Deployment's, each of a removed Project's, or the command's own, which the Store fills with the defaults when
 * left out.
 */
const landing = Effect.fn("Policy.landing")(function* (organizationId: string, command: ConfigCommand) {
  const store = yield* cloudStore;
  const listed = (project: string, only?: string) => storeTry(() => store.read(organizationId, { query: "environments", project })).pipe(
    Effect.map((found) => found.environments.filter((environment) => only === undefined || environment.id === only)),
  );
  const at = (environment: EnvironmentRef) => storeTry(() => store.read(organizationId, { query: "namespace", environment })).pipe(
    Effect.flatMap((found) => listed(found.environment.project, found.environment.id)),
  );
  const ofDeployment = (id: string) => storeTry(() => store.read(organizationId, { query: "deployment", id })).pipe(
    Effect.flatMap((found) => listed(found.environment.project, found.environment.id)),
  );
  switch (command.command) {
    case "sync":
      return yield* at(command.into);
    case "cancel":
      return yield* ofDeployment(command.deployment);
    case "remove":
      if (command.environment !== undefined && command.environment !== null) return yield* at({ project: command.project, environment: command.environment });
      return yield* listed(command.project);
    case "admit":
      if (command.admit === "retry") return yield* ofDeployment(command.deployment);
      return yield* at(command.environment ?? NO_REF);
    default:
      return yield* at(commandEnvironment(command) ?? NO_REF);
  }
});

const SEVERITY = { deny: 2, ask: 1, allow: 0 } as const;

/**
 * What `who`'s Store `command` gets once the Organization's rules are weighed in every Environment it lands in, with
 * `facts` about where it lands; null for a write that is no change. Where it lands is read only when a rule names the
 * change. When that can't be read, every deny and ask for it holds wherever it was set, and no allow does.
 */
export const changeDecision = Effect.fn("Policy.changeDecision")(function* (organizationId: string, who: Who, command: ConfigCommand, facts: Omit<Place, "rules" | "lands" | "protected"> = {}) {
  const change = storeChange(command);
  if (change === null) return null;
  const rules = yield* organizationRules(organizationId);
  if (!rules.some((rule) => rule.action === change)) return decide(who, change, { ...facts, rules });
  const landed = yield* landing(organizationId, command).pipe(Effect.catchTag("StoreRefused", () => Effect.succeed([])));
  const [first, ...rest] = landed.map((environment) => decide(who, change, { ...facts, rules, lands: { environment: environment.id }, protected: environment.protected }));
  if (first === undefined) {
    const anywhere = rules.flatMap((rule) => rule.effect === "allow" ? [] : [{ ...rule, environment: null }]);
    return decide(who, change, { ...facts, rules: anywhere });
  }
  // On equal effect the Organization's rule wins, so a built-in deny in one Environment never hides its deny in another.
  const weight = (decision: Decision) => SEVERITY[decision.effect] * 2 + (decision.rule.source === "organization" ? 1 : 0);
  return rest.reduce((worst, each) => weight(each) > weight(worst) ? each : worst, first);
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
export type ListedRule = OrganizationRule & {
  readonly place: string | null;
  readonly tokenName: string | null;
  readonly setBy: string | null;
  readonly setAt: string;
};

/**
 * The Organization's rules as Settings and `ployz permissions` show them: those an owner or admin set, and the built-in
 * Protected rule's places, one per Protected Environment.
 */
export const listAllRules = Effect.fn("Policy.listAll")(function* (organizationId: string) {
  return { rules: yield* listRules(organizationId), protected: yield* protectedPlaces(organizationId) };
});

export const listRules = Effect.fn("Policy.list")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle
    .select({ ...ruleColumns, tokenName: organizationToken.name, setBy: user.email, setAt: organizationPolicy.createdAt })
    .from(organizationPolicy)
    .leftJoin(user, eq(user.id, organizationPolicy.createdByUserId))
    .leftJoin(member, setter(organizationId))
    .leftJoin(organizationToken, eq(organizationToken.id, organizationPolicy.tokenId))
    .where(eq(organizationPolicy.organizationId, organizationId))
    .orderBy(asc(organizationPolicy.action), asc(organizationPolicy.createdAt));
  const places = yield* placesOf(organizationId, rows.flatMap((row) => row.environment === null ? [] : [row.environment]));
  return rows.flatMap(({ setterRole, ...row }): ListedRule[] => isStored(row) ? [{
    ...row,
    setterProtects: roleCanProtect(setterRole),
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
    isNull(organizationPolicy.tokenId),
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

/** Lets token `token`, which `caller` made for Environment `environment`, deploy there without asking. */
export const allowKeyDeploys = Effect.fn("Policy.allowKeyDeploys")(function* (caller: Caller, token: string, environment: string) {
  const { drizzle } = yield* Database;
  yield* drizzle.insert(organizationPolicy).values({
    organizationId: caller.organization.id, effect: "allow", action: "deploy", environmentId: environment, tokenId: token, createdByUserId: caller.userId,
  });
});
