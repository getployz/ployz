import { sql } from "drizzle-orm";
import { bigint, boolean, check, foreignKey, index, pgTable, primaryKey, text, timestamp, uniqueIndex, uuid } from "drizzle-orm/pg-core";
import { updatedAt } from "#/db/tables";
import type { MachineId } from "@ployz/sdk";
import type { HealthChange } from "#/modules/observe-ingest/crash-logs";
import { organizationMachine } from "#/modules/machines/tables";

const timestamptz = (name: string) => timestamp(name, { mode: "date", withTimezone: true });

/** `salts` marks a signed salt fetch, so a Machine that only fetches salts still counts as in contact. */
export const OBSERVE_STREAMS = ["salts"] as const;
export type ObserveStream = (typeof OBSERVE_STREAMS)[number];

export const observeIngestCursor = pgTable(
  "observe_ingest_cursor",
  {
    organizationId: uuid("organization_id").notNull(),
    machineId: text("machine_id").notNull().$type<MachineId>(),
    stream: text("stream").notNull().$type<ObserveStream>(),
    seq: bigint("seq", { mode: "bigint" }).notNull(),
    updatedAt,
  },
  (table) => [
    primaryKey({ columns: [table.organizationId, table.machineId, table.stream] }),
    foreignKey({
      columns: [table.organizationId, table.machineId],
      foreignColumns: [organizationMachine.organizationId, organizationMachine.machineId],
      name: "observe_ingest_cursor_machine_fk",
    }).onDelete("cascade"),
    check("observe_ingest_cursor_stream_check", sql`${table.stream} in ('salts')`),
  ],
);

export const crashEvent = pgTable(
  "crash_event",
  {
    id: uuid("id").primaryKey().defaultRandom(),
    organizationId: uuid("organization_id").notNull(),
    machineId: text("machine_id").notNull().$type<MachineId>(),
    eventId: text("event_id").notNull(),
    serviceId: text("service_id").notNull(),
    serviceName: text("service_name").notNull(),
    replica: text("replica").notNull(),
    containerId: text("container_id").notNull(),
    deploymentId: text("deployment_id"),
    exitCode: bigint("exit_code", { mode: "number" }),
    oom: boolean("oom").notNull(),
    occurredAt: timestamptz("occurred_at").notNull(),
    receivedAt: timestamptz("received_at").defaultNow().notNull(),
    mailedAt: timestamptz("mailed_at"),
  },
  (table) => [
    uniqueIndex("crash_event_machine_event_idx").on(table.organizationId, table.machineId, table.eventId),
    index("crash_event_service_idx").on(table.organizationId, table.serviceId, table.mailedAt),
    index("crash_event_occurred_idx").on(table.occurredAt),
    index("crash_event_org_occurred_idx").on(table.organizationId, table.occurredAt),
    foreignKey({
      columns: [table.organizationId, table.machineId],
      foreignColumns: [organizationMachine.organizationId, organizationMachine.machineId],
      name: "crash_event_machine_fk",
    }).onDelete("cascade"),
  ],
);

/** Each change of a container's healthcheck result a Machine reported, kept as long as crashes. Nothing mails it. */
export const healthEvent = pgTable(
  "health_event",
  {
    id: uuid("id").primaryKey().defaultRandom(),
    organizationId: uuid("organization_id").notNull(),
    machineId: text("machine_id").notNull().$type<MachineId>(),
    eventId: text("event_id").notNull(),
    serviceId: text("service_id").notNull(),
    serviceName: text("service_name").notNull(),
    replica: text("replica").notNull(),
    containerId: text("container_id").notNull(),
    deploymentId: text("deployment_id"),
    health: text("health").notNull().$type<HealthChange>(),
    occurredAt: timestamptz("occurred_at").notNull(),
    receivedAt: timestamptz("received_at").defaultNow().notNull(),
  },
  (table) => [
    uniqueIndex("health_event_machine_event_idx").on(table.organizationId, table.machineId, table.eventId),
    index("health_event_occurred_idx").on(table.occurredAt),
    index("health_event_org_occurred_idx").on(table.organizationId, table.occurredAt),
    check("health_event_health_check", sql`${table.health} in ('healthy', 'failing', 'unhealthy')`),
    foreignKey({
      columns: [table.organizationId, table.machineId],
      foreignColumns: [organizationMachine.organizationId, organizationMachine.machineId],
      name: "health_event_machine_fk",
    }).onDelete("cascade"),
  ],
);
