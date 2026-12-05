import { sql } from "drizzle-orm";
import { check, pgTable, text, uuid } from "drizzle-orm/pg-core";
import { updatedAt } from "#/db/tables";
import { user } from "#/modules/identity/tables";
import { organization } from "#/modules/organization/tables";

/** What asks a person first before an agent's change across the Organization. No row reads as ask. */
export const organizationAsks = pgTable("organization_asks", {
  organizationId: uuid("organization_id").primaryKey()
    .references(() => organization.id, { onDelete: "cascade" }),
  serverRemovals: text("server_removals").default("ask").notNull().$type<"ask" | "allow">(),
  changedByUserId: uuid("changed_by_user_id").references(() => user.id, { onDelete: "set null" }),
  updatedAt,
}, (table) => [
  check("organization_asks_server_removals_check", sql`${table.serverRemovals} in ('ask', 'allow')`),
]);
