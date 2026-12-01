import { sql } from "drizzle-orm";
import { check, pgTable, primaryKey, text, uuid } from "drizzle-orm/pg-core";
import { createdAt } from "#/db/tables";
import { user } from "#/modules/identity/tables";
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
