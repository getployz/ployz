import { bigint, jsonb, pgTable, primaryKey, text, timestamp, uuid } from "drizzle-orm/pg-core";
import { organization } from "#/modules/organization/tables";

export type ServiceRef = { readonly namespace: string; readonly service: string };

/**
 * How one drive left one Service. `live` and `unchanged` both say the commit runs, and `unchanged` that it already did,
 * unless its reason says why the Service was left alone.
 * `unknown` is for a drive whose end nobody saw, or one that left a stopped Service alone, and its reason says which.
 */
export type ServiceEnd = ServiceRef & { readonly state: "live" | "unchanged" | "failed" | "unknown"; readonly reason: string | null };

/**
 * One row per branch a signed rule ships: the last drive that built it, and the ask for its newest commit that waits for
 * its turn, if any. A drive that starts on the branch overwrites the one before it.
 */
export const branchShip = pgTable("branch_ship", {
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  repositoryId: bigint("repository_id", { mode: "number" }).notNull(),
  branch: text("branch").notNull(),
  /** Every Service the last drive ships. */
  services: jsonb("services").notNull().$type<readonly ServiceRef[]>(),
  /** The waiting ask's drive, by its event key. */
  askedKey: text("asked_key"),
  askedAt: timestamp("asked_at", { mode: "date", withTimezone: true }),
  /** The Services the waiting ask ships. */
  askedServices: jsonb("asked_services").notNull().default([]).$type<readonly ServiceRef[]>(),
  /** The last drive that started, by its event key. */
  driveKey: text("drive_key"),
  commit: text("commit"),
  startedAt: timestamp("started_at", { mode: "date", withTimezone: true }),
  endedAt: timestamp("ended_at", { mode: "date", withTimezone: true }),
  ends: jsonb("ends").$type<readonly ServiceEnd[]>(),
}, (table) => [primaryKey({ columns: [table.organizationId, table.repositoryId, table.branch] })]);

/**
 * A Service a person rolled back, or gave another image, and when they handed that Deploy over. It stays on it until a
 * push sent later ships.
 */
export const servicePick = pgTable("service_pick", {
  organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
  namespace: text("namespace").notNull(),
  service: text("service").notNull(),
  pickedAt: timestamp("picked_at", { mode: "date", withTimezone: true }).notNull(),
}, (table) => [primaryKey({ columns: [table.organizationId, table.namespace, table.service] })]);
