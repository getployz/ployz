import type { PasskeyPublicKey, Signed } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { check, foreignKey, jsonb, pgTable, primaryKey, text, timestamp, uuid } from "drizzle-orm/pg-core";
import { createdAt } from "#/db/tables";
import { organization } from "#/modules/organization/tables";

/**
 * The keys of a person who left an Organization, until every one of its Servers removed them. `steps` are the removals
 * an owner or admin signed, which Cloud only hands on; null until someone signs them. `userId` has no reference, so a
 * deleted account's removal still finishes.
 */
export const memberKeyRemoval = pgTable("member_key_removal", {
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  userId: uuid("user_id").notNull(),
  name: text("name").notNull(),
  email: text("email").notNull(),
  passkeys: jsonb("passkeys").$type<readonly PasskeyPublicKey[]>().notNull(),
  devices: jsonb("devices").$type<readonly string[]>().notNull(),
  steps: jsonb("steps").$type<readonly Signed[]>(),
  signedBy: uuid("signed_by"),
  signedAt: timestamp("signed_at", { mode: "date", withTimezone: true }),
  createdAt,
}, (table) => [
  primaryKey({ columns: [table.organizationId, table.userId] }),
]);

/** One Server's answer to a signed removal: when it removed every key, or why it refused. */
export const memberKeyRemovalServer = pgTable("member_key_removal_server", {
  organizationId: uuid("organization_id").notNull(),
  userId: uuid("user_id").notNull(),
  machineId: text("machine_id").notNull(),
  removedAt: timestamp("removed_at", { mode: "date", withTimezone: true }),
  refusal: text("refusal"),
  updatedAt: timestamp("updated_at", { mode: "date", withTimezone: true }).defaultNow().notNull(),
}, (table) => [
  primaryKey({ columns: [table.organizationId, table.userId, table.machineId] }),
  foreignKey({ columns: [table.organizationId, table.userId], foreignColumns: [memberKeyRemoval.organizationId, memberKeyRemoval.userId] }).onDelete("cascade"),
  check("member_key_removal_server_answer", sql`(${table.removedAt} is null) <> (${table.refusal} is null)`),
]);
