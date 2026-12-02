import type { MachineId, ServiceMoveReport } from "@ployz/sdk";
import { sql } from "drizzle-orm";
import { check, index, jsonb, pgTable, text } from "drizzle-orm/pg-core";
import { attemptColumns, attemptConstraints, endCodeCheck, machineIdCheck } from "#/modules/inngest/attempt-table";
import { SERVICE_MOVE_END_CODES, SERVICE_MOVE_STATES, type ServiceMoveEndCode, type ServiceMoveState } from "#/modules/service-move/service-move";

export const serviceMove = pgTable(
  "service_move",
  {
    ...attemptColumns<ServiceMoveState>(),
    environmentId: text("environment_id").notNull(),
    /** The Service's name in the Store. */
    service: text("service").notNull(),
    /** The Engine's `namespace/name` for it: one move per Service at a time. */
    qualified: text("qualified").notNull(),
    fromMachineId: text("from_machine_id").notNull().$type<MachineId>(),
    toMachineId: text("to_machine_id").notNull().$type<MachineId>(),
    report: jsonb("report").$type<ServiceMoveReport | null>(),
    endCode: text("end_code").$type<ServiceMoveEndCode | null>(),
    /** The Engine's words when it refused: set exactly when `end_code` is `refused`. */
    refusalMessage: text("refusal_message"),
  },
  (table) => [
    ...attemptConstraints("service_move", table, table.qualified, SERVICE_MOVE_STATES),
    index("service_move_latest_idx").on(table.organizationId, table.environmentId, table.service, table.requestedAt),
    machineIdCheck("service_move_from", table.fromMachineId),
    machineIdCheck("service_move_to", table.toMachineId),
    endCodeCheck("service_move", table, SERVICE_MOVE_END_CODES),
    check(
      "service_move_refusal_check",
      sql`(${table.endCode} is not distinct from 'refused') = (${table.refusalMessage} is not null)
        and (${table.refusalMessage} is null or length(${table.refusalMessage}) between 1 and 1024)`,
    ),
    check(
      "service_move_state_shape_check",
      sql`(
        (${table.state} = 'pending'
          and ${table.startedAt} is null and ${table.endedAt} is null and ${table.report} is null and ${table.endCode} is null)
        or (${table.state} = 'running' and ${table.inngestRunId} is not null
          and ${table.startedAt} is not null and ${table.endedAt} is null and ${table.report} is null and ${table.endCode} is null)
        or (${table.state} = 'moved' and ${table.inngestRunId} is not null
          and ${table.startedAt} is not null and ${table.endedAt} is not null
          and jsonb_typeof(${table.report}) = 'object' and ${table.endCode} is null)
        or (${table.state} in ('failed', 'cancelled')
          and ${table.endedAt} is not null and ${table.report} is null and ${table.endCode} is not null)
        or (${table.state} = 'unknown' and ${table.inngestRunId} is not null
          and ${table.startedAt} is not null and ${table.endedAt} is not null and ${table.report} is null
          and ${table.endCode} is not null)
      )`,
    ),
  ],
);
