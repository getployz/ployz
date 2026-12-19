import { sql } from "drizzle-orm";
import { bigint, check, index, jsonb, pgTable, primaryKey, text, timestamp, uuid } from "drizzle-orm/pg-core";
import { organization } from "#/modules/organization/tables";

/**
 * The dropped Config Store's drafts, Sealed variables, Deployments and settings, copied once by the migration that
 * dropped it so a later import can bring them back. A setting owned by the Organization or a Project has no
 * Environment. `payload` is the source row as `to_jsonb` gave it: Sealed values stay the
 * ciphertext they were. Nothing writes it after that migration.
 */
export const configStoreArchive = pgTable(
  "config_store_archive",
  {
    organizationId: uuid("organization_id")
      .notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    kind: text("kind", { enum: ["draft", "sealed", "deploy", "setting"] }).notNull(),
    source: text("source").notNull(),
    sourceKey: text("source_key").notNull(),
    environmentId: text("environment_id"),
    project: text("project"),
    environment: text("environment"),
    namespace: text("namespace"),
    service: text("service"),
    author: text("author"),
    at: bigint("at", { mode: "number" }),
    payload: jsonb("payload").notNull(),
    archivedAt: timestamp("archived_at", { mode: "date", withTimezone: true }).notNull().defaultNow(),
  },
  (table) => [
    primaryKey({ columns: [table.source, table.sourceKey] }),
    index("config_store_archive_owner_idx").on(table.organizationId, table.kind, table.environmentId),
    check("config_store_archive_kind_check", sql`${table.kind} in ('draft', 'sealed', 'deploy', 'setting')`),
  ],
);
