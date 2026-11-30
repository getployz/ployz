import "@tanstack/react-start/server-only";
import { sql } from "drizzle-orm";
import { Effect } from "effect";
import { organizationSetupCollection } from "./organization-setup.collection";
import { organizationSetup } from "./tables";
import { defineProjection } from "#/collections/change-log/projection.server";
import { Database } from "#/server/database.server";

export const organizationSetupProjection = defineProjection(organizationSetupCollection, (scoped) => Effect.gen(function* () {
  const database = yield* Database;
  const setup = organizationSetup;
  return yield* database.drizzle.select({
    id: setup.organizationId, traffic: setup.traffic, tunnelZone: setup.tunnelZone,
    completed: sql<boolean>`${setup.completedAt} is not null`,
  }).from(setup).where(scoped(setup));
}));
