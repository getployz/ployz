import "@tanstack/react-start/server-only";
import type { ConfigCommand, ConfigTrusted } from "@ployz/sdk";
import { and, eq, sql } from "drizzle-orm";
import { Effect, Semaphore } from "effect";
import { StoreRefused, type StoreRefusal } from "#/lib/refusal";
import { gitSourceEnvironment } from "#/modules/config-store/git-evidence.server";
import { matchesEnvironmentRef } from "#/modules/config-store/environment-ref";
import { storeTry } from "#/modules/config-store/store-sdk.server";
import { type Caller, callerEnvironment } from "#/modules/identity/actor";
import { can, type Permission, refusalFor } from "#/modules/organization/permissions";
import { decide, kindOf } from "#/modules/policy/decide";
import { organizationPolicy } from "#/modules/policy/tables";
import type { StoreRead } from "#/modules/config-store/store.contract";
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
 * Every Protected Environment and what its protection asks of a caller holding `gate`, for the Store's trusted
 * envelope: nothing for Cloud itself or anyone who holds `environments:protect`. Anyone else asks an owner or admin for
 * every write that ships there, except an owner's or admin's token, which asks no one unless an agent deploys with it.
 * Read fresh, as close to the write as Cloud can, so a protection added meanwhile holds.
 */
export const storeProtection = Effect.fn("Policy.storeProtection")(function* (organizationId: string, gate: ProtectionGate) {
  const asks = gate.permissions === undefined || gate.permissions.includes("environments:protect") ? "unasked"
    : gate.protector === true && gate.asks !== "every_deploy" ? "exempt"
    : "asks";
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ environment: organizationPolicy.environmentId }).from(organizationPolicy)
    .where(and(eq(organizationPolicy.organizationId, organizationId), eq(organizationPolicy.effect, "protect"))).pipe(Effect.orDie);
  return Object.fromEntries(rows.flatMap((row) => row.environment === null ? [] : [[row.environment, asks] as const]));
});

/** Store writes holding the shared fence at once, each with a Cloud connection; as many as the Store runs at once. */
const writers = Semaphore.makeUnsafe(8);

/**
 * Runs `write` while no protection of the Organization changes: a Store write holds it shared, each protection change
 * alone. A write reads the protection it sends inside, and the Store answers it only once it committed or rolled back,
 * so a protection change lands wholly before or after it. `write` can't be interrupted, so it never lets the fence go
 * while the Store still runs it.
 */
export const fenced = <A, E, R>(organizationId: string, shared: boolean, write: Effect.Effect<A, E, R>): Effect.Effect<A, E, Database | Exclude<R, Database>> => {
  const held = Effect.gen(function* () {
    const database = yield* Database;
    const key = `protection\n${organizationId}`;
    return yield* database.transaction(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* (shared
        ? drizzle.execute(sql`select pg_advisory_xact_lock_shared(hashtext(${key}))`)
        : drizzle.execute(sql`select pg_advisory_xact_lock(hashtext(${key}))`)).pipe(Effect.orDie);
      return yield* Effect.exit(write);
    })).pipe(Effect.catchTags({ SqlError: Effect.die, DatabasePostCommitFailure: Effect.die }), Effect.flatten);
  }).pipe(Effect.uninterruptible);
  return shared ? writers.withPermits(1)(held) : held;
};

/** Refuses unless `caller` may protect Environment `environmentId`: an owner or admin, signed in as themselves. */
export const mayProtect = (caller: Caller, environmentId: string) => Effect.gen(function* () {
  if (kindOf(caller) !== "full") return yield* new Forbidden({ message: "Only a person protects or unprotects an Environment, not an agent or a token.", userFacing: true });
  const decision = decide({ ...caller, support: null }, "environments:protect", { lands: { environment: environmentId } });
  if (decision.effect === "deny") return yield* new Forbidden({ message: decision.reason, userFacing: true });
});

/** Protect Environment `environmentId` of the caller's Organization; protecting one twice keeps the first rule. */
export const protect = Effect.fn("Policy.protect")(function* (caller: Caller, environmentId: string) {
  yield* mayProtect(caller, environmentId);
  return yield* fenced(caller.organization.id, false, protectChecked(caller, environmentId));
});

const protectChecked = (caller: Caller, environmentId: string) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const [found] = yield* drizzle.execute<{ id: string; preview: boolean }>(sql`
    select e.id, exists (select 1 from config_pr_environment pr where pr.environment_id = e.id) as preview
    from config_environment e where e.organization_id = ${caller.organization.id} and e.id = ${environmentId}`, "objects");
  if (found === undefined) return yield* new Validation({ message: "No such Environment here.", userFacing: true });
  if (found.preview) return yield* new Validation({ message: "Only a Project's own Environments can be Protected, not a PR Environment.", userFacing: true });
  // A removal under way never re-reads protection, so protecting what it takes off would promise what it can't keep.
  const [removing] = yield* drizzle.execute<{ id: string }>(sql`
    select m.id from config_removal_mark m
    where m.state = 'removing' and (m.environment_id = ${environmentId}
      or m.project_id = (select project_id from config_environment where id = ${environmentId}))
    limit 1`, "objects");
  if (removing !== undefined) return yield* new Validation({ message: "It's being removed, so it can't be Protected.", userFacing: true });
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

/** Lift the protection of `environmentId`, as `caller` may; false when it wasn't Protected. */
export const unprotect = Effect.fn("Policy.unprotect")(function* (caller: Caller, environmentId: string) {
  yield* mayProtect(caller, environmentId);
  return yield* fenced(caller.organization.id, false, Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const removed = yield* drizzle.delete(organizationPolicy)
      .where(and(eq(organizationPolicy.organizationId, caller.organization.id), eq(organizationPolicy.effect, "protect"), eq(organizationPolicy.environmentId, environmentId)))
      .returning({ id: organizationPolicy.id });
    return removed.length > 0;
  }));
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

/** Whether Project `id` exists in the Store. */
export const projectExists = (id: string) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.execute<{ id: string }>(sql`select id from config_project where id = ${id}`, "objects");
  return row !== undefined;
}).pipe(Effect.orDie);

/** Drop Environment `environmentId`'s protection rule as Cloud, inside a fence that holds it alone. */
export const unprotectAs = (organizationId: string, environmentId: string) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  yield* drizzle.delete(organizationPolicy)
    .where(and(eq(organizationPolicy.organizationId, organizationId), eq(organizationPolicy.effect, "protect"), eq(organizationPolicy.environmentId, environmentId)));
}).pipe(Effect.orDie);
