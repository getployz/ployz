import "@tanstack/react-start/server-only";
import type { MachineId, QualifiedService } from "@ployz/sdk";
import { and, eq, isNotNull, sql } from "drizzle-orm";
import { Effect } from "effect";
import { attemptRows } from "#/modules/inngest/attempt-row.server";
import { readStore } from "#/modules/config-store/config-store.server";
import { dataCheck, writerStays } from "#/modules/machines/server-drain-volumes";
import { splitQualifiedService } from "#/modules/machines/server-services";
import { serverDrainAttempt } from "#/modules/machines/tables";
import { firstRuntimeRows } from "#/modules/runtime/organization-runtime.server";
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
