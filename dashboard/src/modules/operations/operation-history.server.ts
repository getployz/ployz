import "@tanstack/react-start/server-only";
import type { MachineId, Operation, RunState, Subject, UnknownEnd } from "@ployz/sdk";
import { and, asc, desc, eq, inArray, or, sql } from "drizzle-orm";
import type { PgColumn } from "drizzle-orm/pg-core";
import { Effect, Schema } from "effect";
import { Uuid } from "#/lib/schema";
import { cleanupEndMessage } from "#/modules/machines/namespace-cleanup.server";
import { drainEndMessage } from "#/modules/machines/server-drain.server";
import { machineEnrollmentToken, machineRemoveAttempt, namespaceCleanup, organizationMachine, serverDrainAttempt } from "#/modules/machines/tables";
import { serviceOperations } from "#/modules/service-act/service-act.server";
import { attemptState, skipReason, type UpgradeOutcome } from "#/modules/server-upgrade/server-upgrade";
import { serverUpgradeAttempt } from "#/modules/server-upgrade/tables";
import { volumeRun } from "#/modules/volume-run/tables";
import { Database } from "#/server/database.server";
import { unixSeconds } from "#/lib/time-range";

const RUN_STATES = {
  pending: "accepted",
  requested: "accepted",
  running: "running",
  finished: "done",
  succeeded: "done",
  done: "done",
  failed: "failed",
  cancelled: "failed",
  not_started: "failed",
  missing_identities: "failed",
  unknown: "unknown",
  lost: "unknown",
  yielded: "superseded",
  interrupted: "unknown",
} as const satisfies Record<string, RunState>;


/** Microseconds since the epoch, as Postgres keeps them. A `Date` holds only milliseconds, and an Operation only seconds. */
const micros = (at: PgColumn) => sql<bigint>`(extract(epoch from ${at}) * 1000000)::bigint`.mapWith(BigInt);

type Timed = { readonly at: bigint; readonly operation: Operation };

/**
 * Newest first. Runs requested at the same instant fall back to their attempt, which is unique and named in the answer.
 * Each query orders the same way so its limit keeps what this keeps: a `uuid` sorts by byte, and the upgrade's `text` id needs `collate "C"`.
 */
const newestFirst = (a: Timed, b: Timed) => Number(b.at - a.at) || (a.operation.attempt < b.operation.attempt ? -1 : 1);

const operation = (row: {
  attempt: string; run: string; state: keyof typeof RUN_STATES; end?: UnknownEnd; requestedAt: Date; endedAt: Date | null; reason: string | null;
}): Operation => ({
  attempt: row.attempt,
  run: row.run,
  state: RUN_STATES[row.state],
  end: row.end,
  requested_at: unixSeconds(row.requestedAt),
  ended_at: row.endedAt === null ? null : unixSeconds(row.endedAt),
  reason: row.reason,
  servers: [],
  kept: [],
  unanswered: [],
});

export const dashedAttempt = (hex: string) =>
  /^[0-9a-f]{32}$/.test(hex) ? `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}` : hex;

const isUuid = Schema.is(Uuid);

export const serverNames = Effect.fn("OperationHistory.serverNames")(function* (organizationId: string, machines: readonly MachineId[]) {
  if (machines.length === 0) return new Map<MachineId, string>();
  const { drizzle } = yield* Database;
  const claimed = yield* drizzle.select({ machine: machineEnrollmentToken.claimedMachineId, name: machineEnrollmentToken.claimedName })
    .from(machineEnrollmentToken).where(and(
      eq(machineEnrollmentToken.organizationId, organizationId),
      inArray(machineEnrollmentToken.claimedMachineId, [...machines]),
    )).orderBy(asc(machineEnrollmentToken.claimedAt));
  const kept = yield* drizzle.select({ machine: organizationMachine.machineId, name: organizationMachine.machineName })
    .from(organizationMachine).where(and(eq(organizationMachine.organizationId, organizationId), inArray(organizationMachine.machineId, [...machines])));
  const named = (rows: readonly { machine: MachineId | null; name: string | null }[]) =>
    new Map(rows.flatMap(({ machine, name }) => machine === null || !name ? [] : [[machine, name] as const]));
  const keptNames = named(kept);
  const claimedNames = named(claimed);
  return new Map(machines.flatMap((machine) => {
    const name = keptNames.get(machine) ?? claimedNames.get(machine);
    return name === undefined ? [] : [[machine, name] as const];
  }));
});

const drainOperation = (row: typeof serverDrainAttempt.$inferSelect, name: string) => operation({
  attempt: row.id,
  run: `drain ${name}`,
  state: row.state,
  end: row.endCode === "lost" || row.endCode === "interrupted" ? row.endCode : undefined,
  requestedAt: row.requestedAt,
  endedAt: row.endedAt,
  reason: drainEndMessage(row),
});

/**
 * The Server's newest Drain with a verdict, however many runs came after it: one that finished, failed or was cancelled,
 * or ended `unknown` under an end it names. Ordered as `serverOperations` orders its Drains, so a tie picks what it lists first.
 */
export const settledDrain = Effect.fn("OperationHistory.settledDrain")(function* (organizationId: string, machine: MachineId, known: string | null) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(serverDrainAttempt).where(and(
    eq(serverDrainAttempt.organizationId, organizationId),
    eq(serverDrainAttempt.machineId, machine),
    or(inArray(serverDrainAttempt.state, ["finished", "failed", "cancelled"]), inArray(serverDrainAttempt.endCode, ["lost", "interrupted"])),
  )).orderBy(desc(serverDrainAttempt.requestedAt), asc(serverDrainAttempt.id)).limit(1);
  if (row === undefined) return null;
  return drainOperation(row, row.serverName || known || ((yield* serverNames(organizationId, [machine])).get(machine) ?? machine));
});

const serverOperations = Effect.fn("OperationHistory.server")(function* (
  organizationId: string, machine: MachineId, attempt: string | null, limit: number, known: string | null,
) {
  const { drizzle } = yield* Database;
  const uuid = attempt !== null && isUuid(attempt) ? attempt : null;
  const hex = attempt?.replaceAll("-", "").toLowerCase() ?? null;
  const drains = attempt !== null && uuid === null ? [] : yield* drizzle.select({ row: serverDrainAttempt, at: micros(serverDrainAttempt.requestedAt) }).from(serverDrainAttempt).where(and(
    eq(serverDrainAttempt.organizationId, organizationId),
    eq(serverDrainAttempt.machineId, machine),
    uuid === null ? undefined : eq(serverDrainAttempt.id, uuid),
  )).orderBy(desc(serverDrainAttempt.requestedAt), asc(serverDrainAttempt.id)).limit(limit);
  const removals = attempt !== null && uuid === null ? [] : yield* drizzle.select({ row: machineRemoveAttempt, at: micros(machineRemoveAttempt.createdAt) }).from(machineRemoveAttempt).where(and(
    eq(machineRemoveAttempt.organizationId, organizationId),
    eq(machineRemoveAttempt.machineId, machine),
    uuid === null ? undefined : eq(machineRemoveAttempt.id, uuid),
  )).orderBy(desc(machineRemoveAttempt.createdAt), asc(machineRemoveAttempt.id)).limit(limit);
  // Postgres stamps an attempt's start, so whether it outlived the observation limit is read on its clock.
  const upgrades = yield* drizzle.select({ row: serverUpgradeAttempt, at: micros(serverUpgradeAttempt.startedAt), now: sql`now()`.mapWith(serverUpgradeAttempt.startedAt) }).from(serverUpgradeAttempt).where(and(
    eq(serverUpgradeAttempt.organizationId, organizationId),
    eq(serverUpgradeAttempt.machineId, machine),
    hex === null ? undefined : eq(serverUpgradeAttempt.attemptId, hex),
  )).orderBy(desc(serverUpgradeAttempt.startedAt), sql`${serverUpgradeAttempt.attemptId} collate "C"`).limit(limit);
  // A row keeps the name its run started under, even on a replayed act; older rows have none, so Cloud looks it up for them.
  const looked = known || [...drains, ...removals, ...upgrades].every(({ row }) => row.serverName !== null)
    ? undefined
    : (yield* serverNames(organizationId, [machine])).get(machine);
  const name = (row: { serverName: string | null }) => row.serverName || known || looked || machine;
  return [
    ...drains.map(({ row, at }) => ({ at, operation: drainOperation(row, name(row)) })),
    ...removals.map(({ row, at }) => ({ at, operation: operation({
      attempt: row.id, run: `remove ${name(row)}`, state: row.state, requestedAt: row.createdAt, endedAt: row.terminalAt, reason: row.failureMessage,
    }) })),
    ...upgrades.map(({ row, at, now }) => ({ at, operation: operation({
      attempt: dashedAttempt(row.attemptId),
      run: `upgrade ${name(row)}`,
      state: upgradeOperationState(attemptState(row, now.getTime())),
      requestedAt: row.startedAt,
      endedAt: row.endedAt,
      reason: row.skippedBecause === null ? row.error : skipReason(row.skippedBecause, name(row)),
    }) })),
  ].sort(newestFirst).slice(0, limit).map((timed) => timed.operation);
});

const upgradeOperationState = (state: UpgradeOutcome) =>
  state === "queued" ? "pending" as const : state === "skipped" ? "not_started" as const : state;

const volumeOperations = Effect.fn("OperationHistory.volume")(function* (organizationId: string, volume: string, attempt: string | null, limit: number) {
  if (attempt !== null && !isUuid(attempt)) return [];
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select().from(volumeRun).where(and(
    eq(volumeRun.organizationId, organizationId),
    eq(volumeRun.volumeId, volume),
    attempt === null ? undefined : eq(volumeRun.id, attempt),
  )).orderBy(desc(volumeRun.createdAt)).limit(limit);
  return rows.map((row) => operation({
    attempt: row.id,
    run: `${row.kind.replace("_", " ")} ${row.volumeName}`,
    state: row.state,
    requestedAt: row.createdAt,
    endedAt: row.finishedAt,
    reason: row.message,
  }));
});

const leftoverOperations = Effect.fn("OperationHistory.leftover")(function* (organizationId: string, namespace: string, attempt: string | null, limit: number) {
  if (attempt !== null && !isUuid(attempt)) return [];
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select().from(namespaceCleanup).where(and(
    eq(namespaceCleanup.organizationId, organizationId),
    eq(namespaceCleanup.namespace, namespace),
    attempt === null ? undefined : eq(namespaceCleanup.id, attempt),
  )).orderBy(desc(namespaceCleanup.requestedAt)).limit(limit);
  return rows.map((row) => operation({
    attempt: row.id, run: `clean ${namespace}`, state: row.state, requestedAt: row.requestedAt, endedAt: row.endedAt, reason: cleanupEndMessage(row),
  }));
});

/** `serverName`, the name an act already resolved, names a Server run before any name Cloud looks up. */
export const operationsOn = (organizationId: string, subject: Subject, attempt: string | null, limit: number, serverName: string | null = null) => {
  switch (subject.kind) {
    case "server":
      return serverOperations(organizationId, subject.machine, attempt, limit, serverName);
    case "service":
      return attempt !== null && !isUuid(attempt)
        ? Effect.succeed<Operation[]>([])
        : serviceOperations(organizationId, { environment: subject.environment, service: subject.service }, attempt, limit);
    case "volume":
      return volumeOperations(organizationId, subject.volume, attempt, limit);
    case "leftover":
      return leftoverOperations(organizationId, subject.namespace, attempt, limit);
  }
};
