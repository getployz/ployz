import type { PasskeyPublicKey, Signed } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { check, foreignKey, integer, jsonb, pgTable, primaryKey, text, timestamp, uuid } from "drizzle-orm/pg-core";
import { createdAt } from "#/db/tables";
import { user } from "#/modules/identity/tables";
import { organization } from "#/modules/organization/tables";

export const userDevice = pgTable("user_device", {
  userId: uuid("user_id").notNull().references(() => user.id, { onDelete: "cascade" }),
  code: text("code").notNull(),
  createdAt,
}, (table) => [
  primaryKey({ columns: [table.userId, table.code] }),
  check("user_device_code_shape", sql`${table.code} ~ '^[a-z2-7]{10}$'`),
]);

export const memberKeyRemoval = pgTable("member_key_removal", {
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  userId: uuid("user_id").notNull(),
  name: text("name").notNull(),
  email: text("email").notNull(),
  passkeys: jsonb("passkeys").$type<readonly PasskeyPublicKey[]>().notNull(),
  devices: jsonb("devices").$type<readonly string[]>().notNull(),
  steps: jsonb("steps").$type<readonly Signed[]>(),
  signing: integer("signing").default(0).notNull(),
  signedBy: uuid("signed_by"),
  signedAt: timestamp("signed_at", { mode: "date", withTimezone: true }),
  createdAt,
}, (table) => [
  primaryKey({ columns: [table.organizationId, table.userId] }),
]);

export const memberKeyRemovalServer = pgTable("member_key_removal_server", {
  organizationId: uuid("organization_id").notNull(),
  userId: uuid("user_id").notNull(),
  machineId: text("machine_id").notNull(),
  signing: integer("signing").notNull(),
  removedAt: timestamp("removed_at", { mode: "date", withTimezone: true }),
  refusal: text("refusal"),
  updatedAt: timestamp("updated_at", { mode: "date", withTimezone: true }).defaultNow().notNull(),
}, (table) => [
  primaryKey({ columns: [table.organizationId, table.userId, table.machineId, table.signing] }),
  foreignKey({ columns: [table.organizationId, table.userId], foreignColumns: [memberKeyRemoval.organizationId, memberKeyRemoval.userId] }).onDelete("cascade"),
  check("member_key_removal_server_answer", sql`(${table.removedAt} is null) <> (${table.refusal} is null)`),
]);
