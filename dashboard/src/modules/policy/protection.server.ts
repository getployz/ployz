import "@tanstack/react-start/server-only";
import type { ConfigCommand, ConfigTrusted } from "@ployz/sdk";
import { and, eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { StoreRefused, type StoreRefusal } from "#/lib/refusal";
import { gitSourceEnvironment } from "#/modules/config-store/git-evidence.server";
import { matchesEnvironmentRef } from "#/modules/config-store/environment-ref";
import { storeTry } from "#/modules/config-store/store-sdk.server";
import { type Caller, callerEnvironment } from "#/modules/identity/actor";
import { can, type Permission, refusalFor } from "#/modules/organization/permissions";
import { decide, kindOf } from "#/modules/policy/decide";
import { organizationPolicy } from "#/modules/policy/tables";
import type { StoreCall, StoreRead } from "#/modules/config-store/store.contract";
import { Database } from "#/server/database.server";
import { Forbidden, Validation } from "#/server/public-error";
import { RequestScope } from "#/server/request-scope.server";

/** The Organization's Protected Environments: each one's ID, to the ID of the rule that protects it. Read once per request. */
export const protections = (organizationId: string) => Effect.flatMap(RequestScope, (scope) => scope.once(
  `protections\n${organizationId}`,
  Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const rows = yield* drizzle
      .select({ id: organizationPolicy.id, environment: organizationPolicy.environmentId })
      .from(organizationPolicy)
      .where(and(eq(organizationPolicy.organizationId, organizationId), eq(organizationPolicy.effect, "protect")));
    return new Map(rows.flatMap((row) => row.environment === null ? [] : [[row.environment, row.id] as const]));
  }).pipe(Effect.orDie),
));

/** Whether Environment `environmentId` is Protected. */
export const isProtected = (organizationId: string, environmentId: string) =>
  Effect.map(protections(organizationId), (protecting) => protecting.has(environmentId));

/** Who the Store hears a write from, as Cloud weighs protection for it. */
export type ProtectionGate = {
  readonly permissions?: ReadonlyArray<Permission> | undefined;
  /** The caller's role can protect Environments, though a token's grant may leave `environments:protect` out. */
  readonly protector?: boolean | undefined;
  readonly asks?: ConfigTrusted["asks"] | undefined;
};

/**
 * What each Protected Environment asks of a caller holding `gate`, for the Store's trusted envelope: nothing for Cloud
 * itself or anyone who holds `environments:protect`. Anyone else asks an owner or admin for every write that ships
 * there, except an owner's or admin's token, which asks no one unless an agent deploys with it.
 */
export const storeProtection = Effect.fn("Policy.storeProtection")(function* (organizationId: string, gate: ProtectionGate) {
  if (gate.permissions === undefined || gate.permissions.includes("environments:protect")) return {};
  const asks = gate.protector === true && gate.asks !== "every_deploy" ? "exempt" : "asks";
  const protecting = yield* protections(organizationId);
  return Object.fromEntries([...protecting.keys()].map((environment) => [environment, asks] as const));
});

/**
 * Refuses a removal a Protected Environment holds up: the Environment itself, for anyone, until it is unprotected; a
 * Project holding one, for anyone whose permissions leave out `environments:protect`. Cloud itself names no permissions.
 */
export const guardRemoval = Effect.fn("Policy.guardRemoval")(function* (
  organizationId: string,
  permissions: ReadonlyArray<Permission> | undefined,
  command: ConfigCommand,
  read: StoreRead,
) {
  if (command.command !== "remove") return;
  const protecting = yield* protections(organizationId);
  if (protecting.size === 0) return;
  const listed = yield* Effect.tryPromise(() => read({ query: "environments", project: command.project })).pipe(Effect.orElseSucceed(() => null));
  if (listed === null) return;
  const held = listed.environments.filter((environment) => protecting.has(environment.id));
  if (command.environment !== undefined && command.environment !== null) {
    const named = held.find((environment) => environment.name === command.environment);
    if (named === undefined) return;
    const rule = protecting.get(named.id) ?? "";
    return yield* new StoreRefused({
      code: "unsupported",
      message: `${named.name} is Protected: unprotect it first`,
      details: { protected: named.name, rule, next: `ployz permissions rm ${rule}` },
    });
  }
  if (held.length === 0 || permissions === undefined || permissions.includes("environments:protect")) return;
  return yield* new StoreRefused({
    code: "forbidden",
    message: refusalFor("environments:protect"),
    details: { permission: "environments:protect", protected: held.map((environment) => environment.name).sort() },
  });
});

/** Refuses unless `caller` may protect Environment `environmentId`: an owner or admin, signed in as themselves. */
export const mayProtect = (caller: Caller, environmentId: string) => Effect.gen(function* () {
  if (kindOf(caller) !== "full") return yield* new Forbidden({ message: "Only a person protects or unprotects an Environment, not an agent or a token.", userFacing: true });
  const decision = decide({ ...caller, support: null }, "environments:protect", { lands: { environment: environmentId } });
  if (decision.effect === "deny") return yield* new Forbidden({ message: decision.reason, userFacing: true });
});

/** Protect Environment `environmentId` of the caller's Organization; protecting one twice keeps the first rule. */
export const protect = Effect.fn("Policy.protect")(function* (caller: Caller, environmentId: string) {
  yield* mayProtect(caller, environmentId);
  const { drizzle } = yield* Database;
  const [found] = yield* drizzle.execute<{ id: string; preview: boolean }>(sql`
    select e.id, exists (select 1 from config_pr_environment pr where pr.environment_id = e.id) as preview
    from config_environment e where e.organization_id = ${caller.organization.id} and e.id = ${environmentId}`, "objects");
  if (found === undefined) return yield* new Validation({ message: "No such Environment here.", userFacing: true });
  if (found.preview) return yield* new Validation({ message: "Only a Project's own Environments can be Protected, not a PR Environment.", userFacing: true });
  // Previews never start from a Protected Environment, so one previews start from stays unprotected while they do.
  const [starts] = yield* drizzle.execute<{ repository: string }>(sql`
    select repository from config_pr_plan
    where organization_id = ${caller.organization.id} and plan::jsonb ->> 'start_from' = ${environmentId} and plan::jsonb ? 'preview'
    limit 1`, "objects");
  if (starts !== undefined) {
    return yield* new Validation({ message: `Previews of ${starts.repository} start from this environment. Have them start from another, or turn them off, then protect it.`, userFacing: true });
  }
  return yield* protectAs(caller.organization.id, caller.userId, environmentId);
});

/** Write the rule that protects `environmentId`, as `userId` (null: Cloud itself), unless one already does. */
export const protectAs = Effect.fn("Policy.protectAs")(function* (organizationId: string, userId: string | null, environmentId: string) {
  const { drizzle } = yield* Database;
  yield* drizzle.insert(organizationPolicy)
    .values({ organizationId, effect: "protect", action: null, environmentId, kind: null, createdByUserId: userId })
    .onConflictDoNothing();
  const [row] = yield* drizzle.select({ id: organizationPolicy.id }).from(organizationPolicy).where(and(
    eq(organizationPolicy.organizationId, organizationId),
    eq(organizationPolicy.effect, "protect"),
    eq(organizationPolicy.environmentId, environmentId),
  ));
  return { id: row?.id ?? (yield* Effect.die("a protect rule's upsert left no row")) };
});

/**
 * Refuses lifting the last protection in a Project whose previews are on: previews need a Project that has a Protected
 * Environment, so they know which one production is.
 */
export const keepsPreviewsProduction = Effect.fn("Policy.keepsPreviewsProduction")(function* (organizationId: string, environmentId: string) {
  const { drizzle } = yield* Database;
  const [last] = yield* drizzle.execute<{ repository: string }>(sql`
    select pr.repository from config_environment e
    join config_pr_plan pr on pr.project_id = e.project_id and pr.plan::jsonb ? 'preview'
    where e.organization_id = ${organizationId} and e.id = ${environmentId}
      and not exists (
        select 1 from organization_policy p join config_environment other on other.id = p.environment_id
        where p.organization_id = ${organizationId}::uuid and p.effect = 'protect' and other.project_id = e.project_id and other.id <> e.id)
    limit 1`, "objects");
  if (last !== undefined) {
    return yield* new Validation({ message: `Previews of ${last.repository} need a Protected environment in this project. Turn them off, or protect another environment first.`, userFacing: true });
  }
});

/** Lift the protection of `environmentId`, as `caller` may; false when it wasn't Protected. */
export const unprotect = Effect.fn("Policy.unprotect")(function* (caller: Caller, environmentId: string) {
  yield* mayProtect(caller, environmentId);
  yield* keepsPreviewsProduction(caller.organization.id, environmentId);
  const { drizzle } = yield* Database;
  const removed = yield* drizzle.delete(organizationPolicy)
    .where(and(eq(organizationPolicy.organizationId, caller.organization.id), eq(organizationPolicy.effect, "protect"), eq(organizationPolicy.environmentId, environmentId)))
    .returning({ id: organizationPolicy.id });
  return removed.length > 0;
});

/**
 * The refusal of a `caller` who doesn't hold `environments:protect` in Environment `environment` (an ID), or whose
 * token's Environment leaves it out, or null when they may.
 */
export const protectorOnly = (caller: Pick<Caller, "role" | "support" | "credential">, environment: string): StoreRefusal | null => {
  const decision = decide(caller, "environments:protect", { lands: { environment } });
  if (decision.effect !== "deny") return null;
  const details = decision.rule.id === "token:environment" ? { environment: callerEnvironment(caller) ?? null } : null;
  return { code: "forbidden", message: decision.reason, details };
};

/**
 * Whether `caller`'s Member role can protect Environments, though a token's grant may leave `environments:protect` out: an
 * owner's or admin's Deploy token ships into a Protected Environment as they would, without asking another protector.
 */
export const protector = (caller: Pick<Caller, "role">) => caller.role !== null && can(caller.role, "environments:protect");

/**
 * Refuses `command` when it connects, changes or clears a repository or deploy branch in a Protected Environment and
 * `permissions` lacks `environments:protect`. Cloud itself names none and is never refused. The Store refuses the same
 * write; this refuses before Cloud asks GitHub about it.
 */
export const guardSource = Effect.fn("Policy.guardSource")(function* (
  organizationId: string,
  permissions: ReadonlyArray<Permission> | undefined,
  command: ConfigCommand,
  read: StoreRead,
) {
  if (permissions === undefined || permissions.includes("environments:protect")) return;
  const ref = gitSourceEnvironment(command);
  if (ref === undefined) return;
  const protecting = yield* protections(organizationId);
  if (protecting.size === 0) return;
  const { environments } = yield* storeTry(() => read({ query: "environments", project: ref.project ?? null }));
  const environment = environments.find((candidate) => matchesEnvironmentRef(candidate, ref));
  if (environment === undefined || !protecting.has(environment.id)) return;
  return yield* new StoreRefused({ code: "forbidden", message: refusalFor("environments:protect"), details: null });
});

const NEVER_FROM_PROTECTED = "Previews never start from a Protected Environment";

/**
 * Refuses a preview that could start from production. Servers can't tell production, so Cloud refuses what could be: a
 * preview rule kept in a Project without a Protected Environment, which hasn't said which one production is, and a
 * Parent that is Protected, whether a rule is drafted from it or kept for it.
 */
export const guardPreviews = Effect.fn("Policy.guardPreviews")(function* (organizationId: string, call: StoreCall, read: StoreRead) {
  const asked = call.operation === "read" && call.query.query === "preview_rule" ? { project: call.query.project ?? null, startFrom: call.query.start_from, keeps: false }
    : call.operation === "write" && call.command.command === "set_pr_plan" && call.command.preview_rule != null
      ? { project: call.command.project ?? null, startFrom: call.command.start_from ?? null, keeps: true, repository: call.command.repository }
      : null;
  if (asked === null) return;
  const protecting = yield* protections(organizationId);
  const listed = yield* Effect.tryPromise(() => read({ query: "environments", project: asked.project })).pipe(Effect.orElseSucceed(() => null));
  if (listed === null) return;
  const held = listed.environments.filter((environment) => protecting.has(environment.id));
  if (asked.keeps && held.length === 0) {
    return yield* new StoreRefused({ code: "invalid_argument", message: "Protect production first: previews need a Project that has a Protected Environment", details: {} });
  }
  let parent = asked.startFrom;
  if (parent === null && "repository" in asked) {
    const plans = yield* Effect.tryPromise(() => read({ query: "pr_plans", project: asked.project })).pipe(Effect.orElseSucceed(() => null));
    parent = plans?.plans.find((plan) => plan.repository === asked.repository)?.start_from ?? null;
  }
  if (parent !== null && held.some((environment) => environment.name === parent)) {
    return yield* new StoreRefused({ code: "invalid_argument", message: NEVER_FROM_PROTECTED, details: asked.keeps ? {} : { start_from: parent } });
  }
});
