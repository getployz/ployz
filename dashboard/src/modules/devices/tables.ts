import { sql } from "drizzle-orm";
import type { KeyMember } from "@ployz/sdk";
import { check, jsonb, pgTable, primaryKey, text, timestamp, uuid } from "drizzle-orm/pg-core";
import { createdAt } from "#/db/tables";
import { organization } from "#/modules/organization/tables";
import { user } from "#/modules/identity/tables";

/** A Server a Device trust names, by the Machine ID and WireGuard key its own Inspect reported. */
export type DeviceMember = KeyMember;

export type DeviceRefusal = { readonly servers: readonly string[]; readonly passkey: string | null };

/**
 * A pending Device request: the public key a `ployz` device asked to be admitted with, under the code its holder reads
 * out. Cloud only relays it; a Machine admits the Device. It reads as gone once expired.
 *
 * `cluster` and `members` are what `ployz login` read from the Servers: the Cluster key and the Servers that don't trust
 * the Device yet, which a passkey's approval names. `approval` is that passkey-answered step, carried to the CLI, which
 * hands it to each Server; it reads as absent once its signed window has passed, `approved_at` plus ten minutes.
 */
export const deviceRequest = pgTable("device_request", {
  organizationId: uuid("organization_id").notNull()
    .references(() => organization.id, { onDelete: "cascade" }),
  code: text("code").notNull(),
  key: text("key").notNull(),
  requestedBy: uuid("requested_by").references(() => user.id, { onDelete: "cascade" }),
  cluster: text("cluster"),
  members: jsonb("members").$type<readonly DeviceMember[]>(),
  approval: text("approval"),
  approvedAt: timestamp("approved_at", { mode: "date", withTimezone: true }),
  refusal: jsonb("refusal").$type<DeviceRefusal>(),
  expiresAt: timestamp("expires_at", { mode: "date", withTimezone: true }).notNull(),
  createdAt,
}, (table) => [
  primaryKey({ columns: [table.organizationId, table.code] }),
  check("device_request_code_shape", sql`${table.code} ~ '^[a-z2-7]{10}$'`),
  check("device_request_key_shape", sql`${table.key} ~ '^[0-9a-f]{64}$'`),
]);
