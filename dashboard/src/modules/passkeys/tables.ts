import { sql } from "drizzle-orm";
import { check, foreignKey, index, pgTable, primaryKey, text, uuid } from "drizzle-orm/pg-core";
import { createdAt } from "#/db/tables";
import { session, user } from "#/modules/identity/tables";
import { member, organization } from "#/modules/organization/tables";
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

export type RecoveryHolderKind = "passkey" | "device";

export const organizationRecoveryCopy = pgTable("organization_recovery_copy", {
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  sealingPublicKey: text("sealing_public_key").notNull(),
  holderKind: text("holder_kind").$type<RecoveryHolderKind>().notNull(),
  holderCode: text("holder_code").notNull(),
  userId: uuid("user_id").notNull(),
  passkeyCode: text("passkey_code"),
  sessionId: uuid("session_id").references(() => session.id, { onDelete: "cascade" }),
  copy: text("copy").notNull(),
  createdAt,
}, (table) => [
  primaryKey({ columns: [table.organizationId, table.sealingPublicKey, table.holderKind, table.holderCode] }),
  foreignKey({
    name: "organization_recovery_copy_passkey_fkey",
    columns: [table.userId, table.passkeyCode],
    foreignColumns: [passkey.userId, passkey.code],
  }).onDelete("cascade"),
  foreignKey({
    name: "organization_recovery_copy_member_fkey",
    columns: [table.userId, table.organizationId],
    foreignColumns: [member.userId, member.organizationId],
  }).onDelete("cascade"),
  index("organization_recovery_copy_user_idx").on(table.organizationId, table.userId, table.sealingPublicKey),
  check("organization_recovery_copy_holder_check", sql`(${table.holderKind} = 'passkey' and ${table.passkeyCode} = ${table.holderCode} and ${table.sessionId} is null) or (${table.holderKind} = 'device' and ${table.passkeyCode} is null and ${table.sessionId} is not null)`),
  check("organization_recovery_copy_holder_code_check", sql`${table.holderCode} ~ '^[a-z2-7]{10}$'`),
  check("organization_recovery_copy_sealing_public_key_check", sql`${table.sealingPublicKey} ~ '^[A-Za-z0-9+/]{43}=$'`),
  check("organization_recovery_copy_copy_check", sql`${table.copy} ~ '^[A-Za-z0-9+/]{107}=$'`),
]);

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
