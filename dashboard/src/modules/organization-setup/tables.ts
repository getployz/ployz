import { sql } from "drizzle-orm";
import { check, pgTable, text, timestamp, uuid } from "drizzle-orm/pg-core";
import { createdAt, sqlStringLiterals, updatedAt } from "#/db/tables";
import { organization } from "#/modules/organization/tables";
import { TRAFFIC_PLANS, type TrafficPlanKind } from "./organization-setup";

/**
 * An Organization's Setup: how its first Server takes web traffic, chosen before any Server exists, and when an owner or
 * admin finished. No row, or no `completed_at`, keeps the Organization at Setup. The plan holds no Cloudflare credential:
 * the token stays in the tab that chose it until the first Server joins.
 */
export const organizationSetup = pgTable("organization_setup", {
  organizationId: uuid("organization_id").primaryKey().references(() => organization.id, { onDelete: "cascade" }),
  traffic: text("traffic").$type<TrafficPlanKind>(),
  tunnelZone: text("tunnel_zone"),
  completedAt: timestamp("completed_at", { mode: "date", withTimezone: true }),
  createdAt,
  updatedAt,
}, (table) => [
  check("organization_setup_traffic_check", sql`${table.traffic} is null or ${table.traffic} in (${sqlStringLiterals(TRAFFIC_PLANS)})`),
  check("organization_setup_zone_check", sql`coalesce(${table.traffic} = 'tunnel', false) = (${table.tunnelZone} is not null)
    and (${table.tunnelZone} is null or ${table.tunnelZone} ~ '^[a-z0-9.-]+\\.[a-z0-9-]+$')`),
]);
