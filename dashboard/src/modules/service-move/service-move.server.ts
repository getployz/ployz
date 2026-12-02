import "@tanstack/react-start/server-only";
import type { MachineId, Operation } from "@ployz/sdk";
import { and, desc, eq, inArray, isNull, or, sql } from "drizzle-orm";
import { Clock, Effect } from "effect";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { cloudStore, deployDialOf, storeTry } from "#/modules/config-store/store-sdk.server";
import { attemptRows, ready, settled, within } from "#/modules/inngest/attempt-row.server";
import { enqueueEvent } from "#/modules/inngest/outbox.server";
import type { Admission } from "#/modules/operations/keyed.server";
import { busyRefusal } from "#/modules/service-act/service-act";
import { serviceAct } from "#/modules/service-act/tables";
import {
  SERVICE_MOVE_ALIVE_MS,
  SERVICE_MOVE_CALL_LIMIT_MS,
  SERVICE_MOVE_END_CODES,
  SERVICE_MOVE_PENDING_LIMIT_MS,
  SERVICE_MOVE_RUNNING_LIMIT_MS,
  type ServiceMoveEndCode,
  type ServiceMoveProgress,
} from "#/modules/service-move/service-move";
import { type ServiceMoveRequestedEventData, serviceMoveRequested } from "#/modules/service-move/service-move.events";
import { serviceMove } from "#/modules/service-move/tables";
import { Database } from "#/server/database.server";
import { Conflict } from "#/server/public-error";
import { checkedNow } from "#/db/tables";

type MoveRow = typeof serviceMove.$inferSelect;
type MoveRequest = ServiceMoveRequestedEventData;

const rows = attemptRows(serviceMove, "The move was not found.");

const ended = (code: Exclude<ServiceMoveEndCode, "refused">) =>
  ({ state: SERVICE_MOVE_END_CODES[code], endCode: code, refusalMessage: null, endedAt: sql`now()` }) as const;
const refused = (message: string) =>
  ({ state: SERVICE_MOVE_END_CODES.refused, endCode: "refused", refusalMessage: within(message), endedAt: sql`now()` }) as const;

export const progressOf = (row: MoveRow): ServiceMoveProgress => ({
  id: row.id,
  state: row.state,
  landedOn: row.report?.to.name ?? null,
  from: row.report?.from.name ?? null,
  old: row.report?.old.kind ?? null,
  endCode: row.endCode,
  refusalMessage: row.refusalMessage,
});

export type ServiceMoveInput = {
  readonly attemptId: string;
  readonly environmentId: string;
  readonly service: string;
  readonly qualified: string;
  readonly from: MachineId;
  readonly to: MachineId;
};

/** Holds the Service's admission until the transaction ends, so a move and a restart, start or stop can't both pass. */
export const lockServiceAdmission = (organizationId: string, qualified: string) =>
  Effect.flatMap(Database, ({ drizzle }) =>
    drizzle.execute(sql`select pg_advisory_xact_lock(hashtextextended(${`service-admission:${organizationId}/${qualified}`}, 0))`));

const seconds = (at: Date) => Math.floor(at.getTime() / 1000);

const busyOperation = (row: { readonly id: string; readonly run: string; readonly state: "accepted" | "running"; readonly requestedAt: Date }) =>
  ({
    attempt: row.id,
    run: row.run,
    state: row.state,
    requested_at: seconds(row.requestedAt),
    ended_at: null,
    reason: null,
    servers: [],
    kept: [],
    unanswered: [],
  }) satisfies Operation;

export const activeServiceMove = Effect.fn("ServiceMove.active")(function* (organizationId: string, qualified: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(serviceMove)
    .where(and(eq(serviceMove.organizationId, organizationId), eq(serviceMove.qualified, qualified), rows.active)).limit(1);
  if (row === undefined) return null;
  return busyOperation({ id: row.id, run: `move ${row.service}`, state: row.state === "pending" ? "accepted" : "running", requestedAt: row.requestedAt });
});

const activeAct = Effect.fn("ServiceMove.activeAct")(function* (organizationId: string, input: ServiceMoveInput) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(serviceAct).where(and(
    eq(serviceAct.organizationId, organizationId),
    eq(serviceAct.environmentId, input.environmentId),
    sql`${serviceAct.namespace} || '/' || ${serviceAct.runtime} = ${input.qualified}`,
    inArray(serviceAct.state, ["accepted", "running"]),
  )).limit(1);
  if (row === undefined) return null;
  return busyOperation({ id: row.id, run: `${row.verb} ${row.service}`, state: row.state === "accepted" ? "accepted" : "running", requestedAt: row.requestedAt });
});

/** Run in the admission's transaction: the lock it takes holds until that commits. */
export const requestServiceMove = Effect.fn("ServiceMove.request")(function* (
  caller: { readonly organizationId: string; readonly userId: string },
  input: ServiceMoveInput,
) {
  yield* lockServiceAdmission(caller.organizationId, input.qualified);
  const acting = yield* activeAct(caller.organizationId, input);
  if (acting !== null) return { ok: false, refusal: busyRefusal(input.service, acting) } satisfies Admission;
  const { drizzle } = yield* Database;
  const [inserted] = yield* drizzle.insert(serviceMove).values({
    id: input.attemptId,
    organizationId: caller.organizationId,
    requestedByUserId: caller.userId,
    environmentId: input.environmentId,
    service: input.service,
    qualified: input.qualified,
    fromMachineId: input.from,
    toMachineId: input.to,
  }).onConflictDoNothing().returning();
  if (inserted !== undefined) {
    yield* enqueueEvent(serviceMoveRequested.create({ attemptId: inserted.id, organizationId: inserted.organizationId }));
    return { ok: true, id: inserted.id } satisfies Admission;
  }
  return {
    ok: false,
    refusal: { code: "conflict", message: `${input.service} is already moving.`, details: {} },
  } satisfies Admission;
});

export const bindServiceMoveRun = (request: MoveRequest, runId: string) =>
  rows.bind(request.attemptId, runId, [eq(serviceMove.organizationId, request.organizationId)]);

/**
 * Ask the Engine once (see `attemptRows`' `executeOnce`), with the deadline inside the native call. A row this run
 * claimed stays running while that call may still be alive, so a retried step waits rather than ending it and freeing
 * the Service mid-move. Only the Engine's own refusal ends it refused; `unavailable` may come after the new copy
 * started, so it ends lost.
 */
export const executeServiceMoveOnce = Effect.fn("ServiceMove.execute")(function* (request: MoveRequest, runId: string) {
  const { drizzle } = yield* Database;
  const id = request.attemptId;
  const state = yield* rows.executeOnce({
    id,
    runId,
    lost: null,
    endsFrom: ["running"],
    prepare: Effect.gen(function* () {
      const [row] = yield* drizzle.select().from(serviceMove).where(eq(serviceMove.id, id));
      if (row === undefined) return settled(yield* rows.stateOf(id));
      const { connections, expect } = yield* deployDialOf(request.organizationId);
      const store = yield* cloudStore;
      return ready({ row, store, connections, expect });
    }),
    call: ({ row, store, connections, expect }) =>
      storeTry(() => store.moveCopy(request.organizationId, { service: row.qualified, to: row.toMachineId, from: row.fromMachineId }, connections, expect, SERVICE_MOVE_CALL_LIMIT_MS)).pipe(
        Effect.map((report) => ({ state: "moved" as const, report, endCode: null, refusalMessage: null, endedAt: sql`now()` })),
        Effect.catch((refusal) => Effect.succeed(refusal.code === "unavailable"
          ? ended("lost")
          : refused(refusal.message.trim() || "The move was refused."))),
        Effect.catchDefect(() => Effect.succeed(ended("lost"))),
      ),
  });
  if (state !== "running") return { attemptId: id, state };
  const [running] = yield* drizzle.select({ startedAt: serviceMove.startedAt }).from(serviceMove).where(rows.owned(id, runId));
  const now = yield* Clock.currentTimeMillis;
  if (running?.startedAt == null || now < running.startedAt.getTime() + SERVICE_MOVE_ALIVE_MS) return { attemptId: id, state };
  return { attemptId: id, state: (yield* rows.end(id, runId, ended("lost"), ["running"])) ?? (yield* rows.stateOf(id)) };
});

const RUN_ENDS = { failure: "not_started", cancellation: "cancelled" } as const satisfies Record<string, Exclude<ServiceMoveEndCode, "refused">>;

/**
 * A run that failed for good or was cancelled ends only a pending row, which never asked the Engine. A running row's
 * call may still be alive, so it stays active until that call answers or the sweep ends it past the call's deadline.
 */
export const closeServiceMoveRun = Effect.fn("ServiceMove.closeRun")(function* (runId: string, reason: keyof typeof RUN_ENDS, attemptId?: string) {
  const { drizzle } = yield* Database;
  const closed = yield* drizzle.update(serviceMove).set(ended(RUN_ENDS[reason])).where(and(
    eq(serviceMove.state, "pending"),
    or(
      eq(serviceMove.inngestRunId, runId),
      attemptId === undefined ? undefined : and(eq(serviceMove.id, attemptId), or(isNull(serviceMove.inngestRunId), eq(serviceMove.inngestRunId, runId))),
    ),
  )).returning({ id: serviceMove.id });
  return closed.length;
});

export const closeStaleServiceMoves = Effect.fn("ServiceMove.closeStale")(function* () {
  const { running, pending } = yield* rows.closeStale({
    running: { limitMs: SERVICE_MOVE_RUNNING_LIMIT_MS, end: ended("lost") },
    pending: {
      end: ended("not_started"),
      when: sql`${serviceMove.requestedAt} < ${checkedNow()} - make_interval(secs => ${SERVICE_MOVE_PENDING_LIMIT_MS / 1000})`,
    },
  });
  return { failed: pending, unknown: running };
});

export const latestServiceMove = Effect.fn("ServiceMove.latest")(function* (
  organizationId: string,
  subject: { readonly environment: string; readonly service: string },
) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(serviceMove).where(and(
    eq(serviceMove.organizationId, organizationId),
    eq(serviceMove.environmentId, subject.environment),
    eq(serviceMove.service, subject.service),
  )).orderBy(desc(serviceMove.requestedAt), desc(serviceMove.id)).limit(1);
  return row === undefined ? null : progressOf(row);
});

export const moveChoices = Effect.fn("ServiceMove.choices")(function* (organizationId: string, qualified: string) {
  const { connections, expect } = yield* deployDialOf(organizationId);
  if (connections.length === 0) return yield* new Conflict({ userFacing: true, message: SERVERS_UNANSWERED_MESSAGE });
  const store = yield* cloudStore;
  return yield* storeTry(() => store.moveChoices(organizationId, qualified, connections, expect)).pipe(
    Effect.catch((refusal) => Effect.fail(new Conflict({ userFacing: true, message: refusal.message }))),
  );
});
