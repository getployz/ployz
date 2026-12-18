import { pgTable, primaryKey, text, uniqueIndex, uuid } from "drizzle-orm/pg-core";
import { organization } from "#/modules/organization/tables";

/**
 * Each Environment's Project and Environment names and the Namespace it runs in, so uptime alerts, crash mail and
 * analytics salts can name and find it. Filled from the Config Store when Cloud dropped it; nothing writes it since.
 */
export const environmentPlace = pgTable(
  "environment_place",
  {
    organizationId: uuid("organization_id")
      .notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    environmentId: text("environment_id").notNull(),
    namespace: text("namespace").notNull(),
    project: text("project").notNull(),
    environment: text("environment").notNull(),
  },
  (table) => [
    primaryKey({ columns: [table.organizationId, table.environmentId] }),
    uniqueIndex("environment_place_namespace_idx").on(table.organizationId, table.namespace),
  ],
);
