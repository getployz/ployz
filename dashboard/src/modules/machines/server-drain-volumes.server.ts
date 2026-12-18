import "@tanstack/react-start/server-only";
import type { MachineId, QualifiedService } from "@ployz/sdk";
import { and, eq, inArray, isNotNull, ne, or, sql } from "drizzle-orm";
import { Effect } from "effect";
import { attemptRows } from "#/modules/inngest/attempt-row.server";
import { readStore } from "#/modules/config-store/config-store.server";
import { dataCheck, writerStays } from "#/modules/machines/server-drain-volumes";
import { splitQualifiedService } from "#/modules/machines/server-services";
import { serverDrainAttempt } from "#/modules/machines/tables";
import { firstRuntimeRows } from "#/modules/runtime/organization-runtime.server";
import { volumeRun } from "#/modules/volume-run/tables";
import { ACTIVE_VOLUME_RUN_STATES } from "#/modules/volume-run/volume-run";
import { commitment, laneInputOf } from "#/modules/volume-run/volume-run.rows.server";
import { Database } from "#/server/database.server";

type Request = { readonly attemptId: string; readonly organizationId: string; readonly machineId: MachineId };

const rows = attemptRows(serverDrainAttempt, "The drain request was not found.");

const runningWithReport = (request: Request, runId: string) =>
  and(rows.owned(request.attemptId, runId), eq(serverDrainAttempt.state, "running"), isNotNull(serverDrainAttempt.report));

const withReport = (row: typeof serverDrainAttempt.$inferSelect | undefined) =>
  row === undefined || row.report === null ? null : { ...row, report: row.report };

const ownedReport = Effect.fn("ServerDrain.ownedReport")(function* (request: Request, runId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(serverDrainAttempt).where(runningWithReport(request, runId));
  return withReport(row);
});

const lockOwnedReport = Effect.fn("ServerDrain.lockOwnedReport")(function* (request: Request, runId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(serverDrainAttempt).where(runningWithReport(request, runId)).for("update");
  return withReport(row);
});

export const noteDrainStays = Effect.fn("ServerDrain.noteStays")(function* (request: Request, runId: string) {
  const row = yield* ownedReport(request, runId);
  if (row === null || row.report.stopped !== null) return;
  const pinned = row.report.services.filter((entry) =>
    entry.result === "stays" && entry.reason.kind === "volume" && entry.reason.server.id === request.machineId);
  if (pinned.length === 0) return;
  const frame = yield* firstRuntimeRows(request.organizationId);
  if (frame === null) return yield* Effect.fail(new Error("Cloud couldn't read the cluster to name why the drain's services stay."));
  const { namespaces } = yield* readStore(request.organizationId, { query: "namespaces" });
  const ownerOf = (service: QualifiedService) => namespaces.find(({ namespace }) => namespace === splitQualifiedService(service).namespace);
  const notes = new Map<QualifiedService, string>();
  for (const entry of pinned) {
    const check = dataCheck(frame, entry.service, request.machineId);
    if (check.kind === "named") notes.set(entry.service, check.why);
    if (check.kind === "writes_alone") notes.set(entry.service, writerStays(entry.service, ownerOf(entry.service)));
  }
  if (notes.size === 0) return;
  const database = yield* Database;
  yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const locked = yield* lockOwnedReport(request, runId);
    if (locked === null) return;
    const services = locked.report.services.map((entry) => {
      const detail = notes.get(entry.service);
      return detail === undefined ? entry : { ...entry, detail };
    });
    yield* drizzle.update(serverDrainAttempt).set({ report: { ...locked.report, services } })
      .where(and(rows.owned(request.attemptId, runId), eq(serverDrainAttempt.state, "running")));
  }));
});

export const finishDrain = Effect.fn("ServerDrain.finish")(function* (request: Request, runId: string) {
  const row = yield* ownedReport(request, runId);
  const state = row === null ? null : yield* rows.end(request.attemptId, runId, { state: "finished", endedAt: sql`now()` }, ["running"]);
  return { attemptId: request.attemptId, state: state ?? (yield* rows.stateOf(request.attemptId)) };
});

/**
 * A Volume Run that will start a Service on `machineId`: an active move there, or a committed move or release still owed
 * its start there. While one does, nothing turns services off there or drains it. A move admitted before moves recorded
 * their Server's id names it only by name until its run resolves and pins it, so until then it counts for every
 * Server: a name Cloud knows may be one the Server has since dropped.
 */
export const volumeRunTargeting = Effect.fn("ServerDrain.volumeRunTargeting")(function* (organizationId: string, machineId: MachineId) {
  const { drizzle } = yield* Database;
  const candidates = yield* drizzle.select().from(volumeRun).where(and(
    eq(volumeRun.organizationId, organizationId),
    inArray(volumeRun.kind, ["move", "release"]),
    or(
      inArray(volumeRun.state, ACTIVE_VOLUME_RUN_STATES),
      and(eq(volumeRun.phase, "committed"), eq(volumeRun.current, machineId), ne(volumeRun.state, "done")),
    ),
  ));
  for (const row of candidates) {
    const input = laneInputOf(row);
    const active = ACTIVE_VOLUME_RUN_STATES.some((state) => state === row.state);
    if (active && input.kind === "move" && (input.args.machine === undefined || input.args.machine === machineId)) return row;
    if (active && row.current === machineId) return row;
    if (row.phase === "committed" && row.current === machineId && (yield* commitment(row.volumeId)).owed?.id === row.id) return row;
  }
  return null;
});

export const targetedMessage = (row: typeof volumeRun.$inferSelect) => {
  const input = laneInputOf(row);
  const to = input.kind === "move" && input.args.machine === undefined ? `${input.args.to}, which may be this server` : "this server";
  return `${row.volumeName} is moving to ${to}. Wait for run ${row.id} to finish.`;
};
