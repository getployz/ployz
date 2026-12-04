import { sql } from "drizzle-orm";
import { check, index, pgTable, text, uniqueIndex, uuid } from "drizzle-orm/pg-core";
import { createdAt } from "#/db/tables";
import { organizationToken, user } from "#/modules/identity/tables";
import { organization } from "#/modules/organization/tables";

/**
 * The Organization's own permission rules, which `decide` weighs after the built-in ones. `environment_id` is a Config
 * Store Environment's ID, null for every Environment; `kind` is the kind of caller it binds, null for every kind;
 * `token_id` the one token it binds, set when the token is made and gone with it. One effect per action, place, kind
 * and token: setting another replaces it.
 */
export const organizationPolicy = pgTable("organization_policy", {
  id: uuid("id").primaryKey().defaultRandom(),
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  effect: text("effect").notNull(),
  action: text("action").notNull(),
  environmentId: text("environment_id"),
  kind: text("kind"),
  tokenId: uuid("token_id").references(() => organizationToken.id, { onDelete: "cascade" }),
  createdByUserId: uuid("created_by_user_id").references(() => user.id, { onDelete: "set null" }),
  createdAt,
}, (table) => [
  index("organization_policy_organization_id_idx").on(table.organizationId),
  uniqueIndex("organization_policy_slot_idx").on(table.organizationId, table.action, sql`coalesce(${table.environmentId}, '')`, sql`coalesce(${table.kind}, '')`, sql`coalesce(${table.tokenId}::text, '')`),
  check("organization_policy_effect_check", sql`${table.effect} in ('allow', 'ask', 'deny')`),
  check("organization_policy_kind_check", sql`${table.kind} is null or ${table.kind} in ('full', 'agent', 'ci')`),
]);
