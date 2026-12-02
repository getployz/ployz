import "@tanstack/react-start/server-only";
import type { MachineId } from "@ployz/sdk";
import { and, desc, eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { cloudStore, deployDialOf, storeTry } from "#/modules/config-store/store-sdk.server";
import { attemptRows, ready, settled, within } from "#/modules/inngest/attempt-row.server";
import { enqueueEvent } from "#/modules/inngest/outbox.server";
import type { Admission } from "#/modules/operations/keyed.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { activeServiceAct, busyRefusal } from "#/modules/service-act/service-act.server";
import {
  leftOn,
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
  to: row.report?.to.name ?? null,
  endCode: row.endCode,
  refusalMessage: row.refusalMessage,
  leftOn: row.report === null ? null : leftOn(row.report),
});

export type ServiceMoveInput = {
  readonly attemptId: string;
  readonly environmentId: string;
  readonly service: string;
  readonly qualified: string;
  readonly from: MachineId;
  readonly to: MachineId;
};

/** Write the pending row with its run's event, or refuse while the Service is busy with another move, restart, start or stop. */
export const requestServiceMove = Effect.fn("ServiceMove.request")(function* (
  caller: { readonly organizationId: string; readonly userId: string },
  input: ServiceMoveInput & { readonly runtime: string },
) {
  const busy = yield* activeServiceAct(caller.organizationId, input);
  if (busy !== null) return { ok: false, refusal: busyRefusal(input.service, busy) } satisfies Admission;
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
 * Ask the Engine once (see `attemptRows`' `executeOnce`). The Engine's own error comes before the copy moved, so the
 * row ends refused; anything else may come after it started the new copy, so the row ends lost.
 */
export const executeServiceMoveOnce = Effect.fn("ServiceMove.execute")(function* (request: MoveRequest, runId: string) {
  const { drizzle } = yield* Database;
  const id = request.attemptId;
  const state = yield* rows.executeOnce({
    id,
    runId,
    lost: ended("lost"),
    endsFrom: ["running", "unknown"],
    prepare: Effect.gen(function* () {
      const [row] = yield* drizzle.select().from(serviceMove).where(eq(serviceMove.id, id));
      if (row === undefined) return settled(yield* rows.stateOf(id));
      const { connections, expect } = yield* deployDialOf(request.organizationId);
      const store = yield* cloudStore;
      return ready({ row, store, connections, expect });
    }),
    call: ({ row, store, connections, expect }) =>
      storeTry(() => store.moveCopy(request.organizationId, row.qualified, row.toMachineId, row.fromMachineId, connections, expect)).pipe(
        Effect.map((report) => ({ state: "moved" as const, report, endCode: null, refusalMessage: null, endedAt: sql`now()` })),
        Effect.catch((refusal) => Effect.succeed(refused(refusal.message.trim() || "The move was refused."))),
        Effect.catchDefect(() => Effect.succeed(ended("lost"))),
        Effect.timeoutOrElse({ duration: SERVICE_MOVE_CALL_LIMIT_MS, orElse: () => Effect.succeed(ended("lost")) }),
      ),
  });
  return { attemptId: id, state };
});

const RUN_ENDS = {
  failure: { pending: "not_started", running: "lost" },
  cancellation: { pending: "cancelled", running: "interrupted" },
} as const satisfies Record<string, Record<"pending" | "running", Exclude<ServiceMoveEndCode, "refused">>>;

/** A run that failed for good or was cancelled ends its row: pending never asked the Engine, running may have. */
export const closeServiceMoveRun = (runId: string, reason: keyof typeof RUN_ENDS, attemptId?: string) => {
  const { pending, running } = RUN_ENDS[reason];
  return rows.closeRun(runId, attemptId, (whenPending) => ({
    state: whenPending(SERVICE_MOVE_END_CODES[pending], SERVICE_MOVE_END_CODES[running]),
    endCode: whenPending(pending, running),
  }));
};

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

/** Every Server and whether the copy of `qualified` on `from` could move there now. */
export const moveDestinations = Effect.fn("ServiceMove.destinations")(function* (organizationId: string, qualified: string, from: MachineId) {
  const session = yield* (yield* OrganizationRuntime).open(organizationId);
  if (session.status !== "connected") return yield* new Conflict({ userFacing: true, message: SERVERS_UNANSWERED_MESSAGE });
  return yield* session.connected.moveDestinations(qualified, from).pipe(
    Effect.catch((error) => Effect.fail(new Conflict({ userFacing: true, message: error.message }))),
  );
}, Effect.scoped);
