import "@tanstack/react-start/server-only";
import { sql } from "drizzle-orm";
import { Effect } from "effect";
import { Database } from "#/server/database.server";
import { cloudStore } from "#/modules/config-store/store-sdk.server";

/** Each Environment's place as PROJECT/ENV, by ID, read from the Config Store's rows; a deleted one is left out. */
export const placesOf = Effect.fn("ConfigStore.placesOf")(function* (organizationId: string, ids: ReadonlyArray<string>) {
  if (ids.length === 0) return new Map<string, string>();
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.execute<{ id: string; project: string; environment: string }>(sql`
    select e.id, p.name as project, e.name as environment
    from config_environment e join config_project p on p.id = e.project_id
    where e.organization_id = ${organizationId} and e.id in (${sql.join(ids.map((id) => sql`${id}`), sql`, `)})`, "objects");
  return new Map(rows.map((row) => [row.id, `${row.project}/${row.environment}`]));
});

/** Each Protected Environment's place as PROJECT/ENV, read from the Config Store's rows, in order. */
export const protectedPlaces = Effect.fn("ConfigStore.protectedPlaces")(function* (organizationId: string) {
  // Opening the Store creates its tables, so a fresh Cloud lists none rather than failing.
  yield* cloudStore;
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.execute<{ project: string; environment: string }>(sql`
    select p.name as project, e.name as environment
    from config_environment e join config_project p on p.id = e.project_id
    where e.organization_id = ${organizationId} and e.protected <> 0
    order by p.name, e.name`, "objects");
  return rows.map((row) => `${row.project}/${row.environment}`);
});
