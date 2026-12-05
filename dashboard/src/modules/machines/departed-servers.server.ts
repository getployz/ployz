import "@tanstack/react-start/server-only";
import type { MachineId, RuntimeView } from "@ployz/sdk";
import { and, eq, inArray, sql } from "drizzle-orm";
import { Effect } from "effect";
import { departedServers } from "#/modules/machines/departed-servers";
import { dropRemovedServer } from "#/modules/machines/pairing-release.server";
import { machineRemoveAttempt, organizationMachine } from "#/modules/machines/tables";
import { loadOrganizationConnections } from "#/modules/runtime/connections.server";
import { OrganizationRuntime, RUNTIME_ROWS_TIMEOUT_MS } from "#/modules/runtime/organization-runtime.server";
import { Database } from "#/server/database.server";

/**
 * Cloud learns a Server left from the Cluster, not from whoever removed it: a Server of pairing `generation` that a
 * the runtime rows no longer list loses Cloud's row, as one the Cluster had already forgotten does (`unconfirmed`), so the last
 * Server keeps its row. "asked" while a departed Server still waits on its grace or on Cloud's own removal, so a
 * later change reads it again.
 */
export const recordDepartedServers = Effect.fn("Machines.recordDeparted")(function* (
  organizationId: string,
  generation: string,
  view: Pick<RuntimeView, "machines" | "incomplete">,
) {
  const { drizzle } = yield* Database;
  // Postgres stamps `updatedAt`, so the grace runs on its clock: each row carries its `now()`.
  const rows = yield* drizzle.select({ machineId: organizationMachine.machineId, updatedAt: organizationMachine.updatedAt, now: sql`now()`.mapWith(organizationMachine.updatedAt) })
    .from(organizationMachine)
    .where(and(eq(organizationMachine.organizationId, organizationId), eq(organizationMachine.clusterKey, generation)));
  const now = rows[0]?.now;
  if (now === undefined) return "settled" as const;
  const removing = yield* drizzle.select({ machineId: machineRemoveAttempt.machineId }).from(machineRemoveAttempt)
    .where(and(eq(machineRemoveAttempt.organizationId, organizationId), inArray(machineRemoveAttempt.state, ["pending", "running"])));
  const { departed, held } = departedServers(rows, view, now, new Set(removing.map(({ machineId }) => machineId)));
  for (const machineId of departed) {
    const dropped = yield* dropRemovedServer({ organizationId, machineId, generation, removal: "unconfirmed" });
    yield* Effect.logInfo("The Cluster no longer lists this Server; Cloud let go of its row.", { organizationId, machineId, dropped: dropped.kind });
  }
  return held.length === 0 ? "settled" as const : "asked" as const;
});

export const dropDepartedRow = Effect.fn("Machines.dropDepartedRow")(function* (organizationId: string, machineId: MachineId) {
  const access = yield* loadOrganizationConnections(organizationId);
  const runtime = yield* OrganizationRuntime;
  const session = access.kind === "ready" ? yield* runtime.open(organizationId, { avoiding: machineId }) : null;
  if (access.kind === "ready" && session?.status === "connected") {
    yield* recordDepartedServers(organizationId, access.generation, yield* session.connected.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS));
  }
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ machineId: organizationMachine.machineId }).from(organizationMachine)
    .where(and(eq(organizationMachine.organizationId, organizationId), eq(organizationMachine.machineId, machineId))).limit(1);
  return { dropped: row === undefined };
}, Effect.scoped);
