import type { Patch } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { check, index, integer, jsonb, pgTable, text, timestamp, uniqueIndex, uuid } from "drizzle-orm/pg-core";
import { createdAt, updatedAt } from "#/db/tables";
import { organization } from "#/modules/organization/tables";

/** Who wrote a draft: a person, an agent acting for one, a link a person saved, or the import of a Config Store draft. */
export type DraftAuthor =
  | { readonly kind: "person" | "link"; readonly userId: string }
  | { readonly kind: "agent"; readonly userId: string; readonly client: string | null }
  | { readonly kind: "import" };

/** A setting of a Config Store draft the import couldn't carry into the Patch, and why. */
export type ImportSkip = { readonly service: string | null; readonly setting: string; readonly why: string };

/**
 * An Environment's unsigned changes. `staging` is the one Patch the CLI and the dashboard both edit, saved per edit, one
 * per Environment; every save bumps `revision` and names the revision it read, so two editors never overwrite each
 * other. A `proposal` is a Patch an agent, a link or the Config Store import offers: a person takes it into staging or
 * drops it, which closes it. Cloud stores no signature and nothing here deploys: a person signs on their own device.
 */
export const draftPatch = pgTable("draft_patch", {
  id: uuid("id").primaryKey().defaultRandom(),
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  namespace: text("namespace").notNull(),
  kind: text("kind", { enum: ["staging", "proposal"] }).notNull(),
  author: jsonb("author").notNull().$type<DraftAuthor>(),
  title: text("title"),
  patch: jsonb("patch").notNull().$type<Patch>(),
  revision: integer("revision").notNull().default(1),
  /** What made this proposal, once: a second import of the same Config Store Environment finds it here. */
  sourceKey: text("source_key"),
  skipped: jsonb("skipped").$type<ReadonlyArray<ImportSkip>>(),
  /** When a person took the proposal into staging or dropped it. A closed one stays, so its source makes no second. */
  closedAt: timestamp("closed_at", { withTimezone: true }),
  createdAt,
  updatedAt,
}, (table) => [
  uniqueIndex("draft_patch_staging_idx").on(table.organizationId, table.namespace).where(sql`${table.kind} = 'staging'`),
  uniqueIndex("draft_patch_source_idx").on(table.organizationId, table.sourceKey),
  index("draft_patch_namespace_idx").on(table.organizationId, table.namespace),
  check("draft_patch_kind_check", sql`${table.kind} in ('staging', 'proposal')`),
]);
