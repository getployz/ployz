import "@tanstack/react-start/server-only";
import { parseRegion, parseRegionName } from "@ployz/sdk/config";
import { and, eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { regionName } from "#/modules/machines/tables";
import { requireAccess } from "#/modules/organization/access.server";
import { Database } from "#/server/database.server";
import { Validation } from "#/server/public-error";

type Org = { readonly organizationSlug: string };

/** Each region's display name in Cloud, by its key. */
export const listRegionNames = Effect.fn("RegionNames.list")(function* (actor: Actor, input: Org) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ key: regionName.key, name: regionName.name }).from(regionName)
    .where(eq(regionName.organizationId, organization.id));
  return rows;
});

/** Name region `key` in Cloud, or clear its name with an empty one. Servers never read it. */
export const setRegionName = Effect.fn("RegionNames.set")(function* (actor: Actor, input: Org & { readonly key: string; readonly name: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const key = yield* Effect.try({
    try: () => parseRegion(input.key),
    catch: (cause) => new Validation({ message: cause instanceof Error ? cause.message : "That isn't a region.", field: "key", userFacing: true }),
  });
  const { drizzle } = yield* Database;
  const where = and(eq(regionName.organizationId, organization.id), eq(regionName.key, key));
  if (input.name.trim() === "") {
    yield* drizzle.delete(regionName).where(where);
    return { key, name: null };
  }
  const name = yield* Effect.try({
    try: () => parseRegionName(input.name),
    catch: (cause) => new Validation({ message: cause instanceof Error ? cause.message : "That name can't be a region's.", field: "name", userFacing: true }),
  });
  yield* drizzle.insert(regionName).values({ organizationId: organization.id, key, name })
    .onConflictDoUpdate({ target: [regionName.organizationId, regionName.key], set: { name, updatedAt: sql`now()` } });
  return { key, name };
});
