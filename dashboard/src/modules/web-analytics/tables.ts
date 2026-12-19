import { boolean, bytea, date, pgTable, primaryKey, text, timestamp, uniqueIndex, uuid } from "drizzle-orm/pg-core";

const timestamptz = (name: string) => timestamp(name, { mode: "date", withTimezone: true });

export const analyticsSite = pgTable(
  "analytics_site",
  {
    organizationId: text("organization_id").notNull(),
    namespace: text("namespace").notNull(),
    enabled: boolean("enabled").default(false).notNull(),
    timezone: text("timezone").default("UTC").notNull(),
    updatedAt: timestamptz("updated_at").defaultNow().notNull(),
  },
  (table) => [primaryKey({ columns: [table.organizationId, table.namespace] })],
);

export const analyticsSalt = pgTable(
  "analytics_salt",
  {
    organizationId: text("organization_id").notNull(),
    namespace: text("namespace").notNull(),
    day: date("day", { mode: "string" }).notNull(),
    salt: bytea("salt").notNull(),
    createdAt: timestamptz("created_at").defaultNow().notNull(),
  },
  (table) => [primaryKey({ columns: [table.organizationId, table.namespace, table.day] })],
);

export const analyticsGoal = pgTable(
  "analytics_goal",
  {
    id: uuid("id").primaryKey().defaultRandom(),
    organizationId: text("organization_id").notNull(),
    namespace: text("namespace").notNull(),
    name: text("name").notNull(),
    pathPattern: text("path_pattern").notNull(),
    createdAt: timestamptz("created_at").defaultNow().notNull(),
  },
  (table) => [uniqueIndex("analytics_goal_namespace_path_idx").on(table.organizationId, table.namespace, table.pathPattern)],
);

