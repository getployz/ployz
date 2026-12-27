import type { Patch } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { check, index, integer, jsonb, pgTable, text, timestamp, uniqueIndex, uuid } from "drizzle-orm/pg-core";
import { createdAt, updatedAt } from "#/db/tables";
import type { StagedSources } from "#/modules/drafts/staged-source";
import { organization } from "#/modules/organization/tables";

/** Who wrote a draft: a person, an agent acting for one, a link a person saved, or the import of a Config Store draft. */
export type DraftAuthor =
  | { readonly kind: "person" | "link"; readonly userId: string }
  | { readonly kind: "agent"; readonly userId: string; readonly client: string | null }
  | { readonly kind: "import" };

/** A Deploy that hasn't ended: what it sets, and the lane it runs in. */
export type Landing = { readonly patch: Patch; readonly lane: string };

/** A setting of a Config Store draft the import couldn't carry into the Patch, and why. */
export type ImportSkip = { readonly service: string | null; readonly setting: string; readonly why: string };

/**
 * An Environment's unsigned changes: its one `staging` Patch, which the CLI and the dashboard share, and `proposal`s a
 * person takes into it. Nothing here deploys: a person signs on their own device.
 */
export const draftPatch = pgTable("draft_patch", {
  id: uuid("id").primaryKey().defaultRandom(),
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  namespace: text("namespace").notNull(),
  kind: text("kind", { enum: ["staging", "proposal"] }).notNull(),
  author: jsonb("author").notNull().$type<DraftAuthor>(),
  title: text("title"),
  patch: jsonb("patch").notNull().$type<Patch>(),
  /** Where staged new Services build from. One whose draft is gone may linger here: read them through `sourcesIn`. */
  sources: jsonb("sources").notNull().default({}).$type<StagedSources>(),
  /** What the last Deploy from this staging tried to ship and why it didn't. Gone once it is tried again. */
  unshipped: jsonb("unshipped").$type<{ readonly patch: Patch; readonly why: string }>(),
  /** What was deployed from this staging while the same fields are still staged, the newest last. */
  handed: jsonb("handed").notNull().default([]).$type<ReadonlyArray<Patch>>(),
  /** What the Deploys of this staging that haven't ended are setting, the newest last. */
  landing: jsonb("landing").notNull().default([]).$type<ReadonlyArray<Landing>>(),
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
