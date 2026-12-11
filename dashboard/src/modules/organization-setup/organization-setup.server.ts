import "@tanstack/react-start/server-only";
import { eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { organizationPairing } from "#/modules/runtime/tables";
import { requireAccess } from "#/modules/organization/access.server";
import { Database } from "#/server/database.server";
import { Conflict } from "#/server/public-error";
import { finishRefusal, type TrafficPlan, trafficPlanOf } from "./organization-setup";
import { organizationSetup } from "./tables";

/**
 * Whether a first Server claimed the founding of the Cluster. From then its doors are the Servers' to report, and the
 * traffic plan no longer changes them.
 */
export const hasFirstServer = Effect.fn("OrganizationSetup.hasFirstServer")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [pairing] = yield* drizzle.select({ id: organizationPairing.organizationId }).from(organizationPairing)
    .where(eq(organizationPairing.organizationId, organizationId)).limit(1);
  return pairing !== undefined;
});

/** The Organization's traffic plan, or null when nobody chose one. */
export const readTrafficPlan = Effect.fn("OrganizationSetup.readTrafficPlan")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ traffic: organizationSetup.traffic, tunnelZone: organizationSetup.tunnelZone })
    .from(organizationSetup).where(eq(organizationSetup.organizationId, organizationId));
  return trafficPlanOf(row);
});

/**
 * Save how the first Server takes web traffic. Once a Server exists the Cluster's doors are chosen, and a switch is
 * Public networking's, so the plan is refused.
 */
export const chooseTraffic = Effect.fn("OrganizationSetup.chooseTraffic")(function* (actor: Actor, organizationSlug: string, plan: TrafficPlan) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "servers:operate");
  if (yield* hasFirstServer(organization.id)) {
    return yield* new Conflict({ message: "Your servers already chose. Switch under Servers, Public networking.", userFacing: true });
  }
  const values = { traffic: plan.kind, tunnelZone: plan.kind === "tunnel" ? plan.zone : null };
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.insert(organizationSetup).values({ organizationId: organization.id, ...values })
    .onConflictDoUpdate({ target: organizationSetup.organizationId, set: { ...values, updatedAt: sql`now()` } })
    .returning({
      id: organizationSetup.organizationId, traffic: organizationSetup.traffic, tunnelZone: organizationSetup.tunnelZone,
      completed: sql<boolean>`${organizationSetup.completedAt} is not null`,
    });
  return row ?? (yield* Effect.die("a traffic plan upsert returned no row"));
});

/** End Setup once its required steps are done: the default Cluster's doors are chosen. */
export const finishSetup = Effect.fn("OrganizationSetup.finish")(function* (actor: Actor, organizationSlug: string) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "org:settings");
  const { drizzle } = yield* Database;
  const refusal = finishRefusal({
    trafficFixed: yield* hasFirstServer(organization.id),
    plan: yield* readTrafficPlan(organization.id),
  });
  if (refusal !== null) return yield* new Conflict({ message: refusal, userFacing: true });
  yield* drizzle.insert(organizationSetup).values({ organizationId: organization.id, completedAt: sql`now()` })
    .onConflictDoUpdate({ target: organizationSetup.organizationId, set: { completedAt: sql`coalesce(${organizationSetup.completedAt}, now())`, updatedAt: sql`now()` } });
});
