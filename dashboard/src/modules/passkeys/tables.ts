import { sql } from "drizzle-orm";
import { check, foreignKey, index, pgTable, primaryKey, text, uuid } from "drizzle-orm/pg-core";
import { createdAt } from "#/db/tables";
import { user } from "#/modules/identity/tables";
import { organization } from "#/modules/organization/tables";
import type { PasskeyKey } from "#/modules/passkeys/passkey-key";

/**
 * A passkey a person added in the browser, under the code they read out on a Server. It is theirs in every Organization
 * they belong to. Cloud only files it: a Server trusts the passkey once it founds or joins with the passkey's key on its
 * install line, or someone runs `sudo ployz key add` there with that key, and only the Servers say whether that happened.
 */
export const passkey = pgTable("passkey", {
  userId: uuid("user_id").notNull().references(() => user.id, { onDelete: "cascade" }),
  code: text("code").notNull(),
  credentialId: text("credential_id").notNull(),
  algorithm: text("algorithm").$type<PasskeyKey["algorithm"]>().notNull(),
  publicKey: text("public_key").notNull(),
  account: text("account").notNull(),
  createdAt,
}, (table) => [
  primaryKey({ columns: [table.userId, table.code] }),
  check("passkey_code_shape", sql`${table.code} ~ '^[a-z2-7]{10}$'`),
  check("passkey_algorithm", sql`${table.algorithm} in ('es256', 'eddsa')`),
  check("passkey_key_shape", sql`${table.publicKey} ~ '^[A-Za-z0-9_-]+$'`),
]);

export const organizationPasskeyCopy = pgTable("organization_passkey_copy", {
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  userId: uuid("user_id").notNull(),
  passkeyCode: text("passkey_code").notNull(),
  sealingPublicKey: text("sealing_public_key").notNull(),
  copy: text("copy").notNull(),
  createdAt,
}, (table) => [
  primaryKey({ columns: [table.userId, table.passkeyCode, table.sealingPublicKey] }),
  foreignKey({
    name: "organization_passkey_copy_passkey_fkey",
    columns: [table.userId, table.passkeyCode],
    foreignColumns: [passkey.userId, passkey.code],
  }).onDelete("cascade"),
  index("organization_passkey_copy_organization_idx").on(table.organizationId, table.sealingPublicKey),
  check("organization_passkey_copy_sealing_public_key_check", sql`${table.sealingPublicKey} ~ '^[A-Za-z0-9+/]{43}=$'`),
  check("organization_passkey_copy_copy_check", sql`${table.copy} ~ '^[A-Za-z0-9+/]{107}=$'`),
]);

/** A member asking an Organization's owners and admins to trust one of their passkeys on its Servers. */
export const passkeyTrustAsk = pgTable("passkey_trust_ask", {
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  userId: uuid("user_id").notNull(),
  passkeyCode: text("passkey_code").notNull(),
  createdAt,
}, (table) => [
  primaryKey({ columns: [table.organizationId, table.userId, table.passkeyCode] }),
  foreignKey({
    name: "passkey_trust_ask_passkey_fkey",
    columns: [table.userId, table.passkeyCode],
    foreignColumns: [passkey.userId, passkey.code],
  }).onDelete("cascade"),
]);
