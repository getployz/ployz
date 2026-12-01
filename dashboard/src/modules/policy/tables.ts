import { sql } from "drizzle-orm";
import { check, index, pgTable, text, uniqueIndex, uuid } from "drizzle-orm/pg-core";
import { createdAt } from "#/db/tables";
import { user } from "#/modules/identity/tables";
import { organization } from "#/modules/organization/tables";

/**
 * The Organization's own permission rules, which `decide` weighs after the built-in ones. `environment_id` is a Config
 * Store Environment's ID, null for every Environment; `kind` is the kind of caller it binds, null for every kind. One
 * effect per action, place and kind: setting another replaces it. A `protect` rule makes its Environment a Protected
 * Environment: it names one Environment and no action or kind.
 */
export const organizationPolicy = pgTable("organization_policy", {
  id: uuid("id").primaryKey().defaultRandom(),
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  effect: text("effect").notNull(),
  action: text("action"),
  environmentId: text("environment_id"),
  kind: text("kind"),
  createdByUserId: uuid("created_by_user_id").references(() => user.id, { onDelete: "set null" }),
  createdAt,
}, (table) => [
  index("organization_policy_organization_id_idx").on(table.organizationId),
  uniqueIndex("organization_policy_slot_idx").on(table.organizationId, sql`coalesce(${table.action}, '')`, sql`coalesce(${table.environmentId}, '')`, sql`coalesce(${table.kind}, '')`),
  check("organization_policy_effect_check", sql`${table.effect} in ('allow', 'ask', 'deny', 'protect')`),
  check("organization_policy_kind_check", sql`${table.kind} is null or ${table.kind} in ('full', 'agent', 'ci')`),
  check("organization_policy_shape_check", sql`case when ${table.effect} = 'protect' then ${table.action} is null and ${table.kind} is null and ${table.environmentId} is not null else ${table.action} is not null end`),
]);
