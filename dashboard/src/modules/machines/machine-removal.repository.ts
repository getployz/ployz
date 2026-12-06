import "@tanstack/react-start/server-only";

import type { MachineId, MachineName, Signed } from "@ployz/sdk";
import { and, eq, isNull, sql } from "drizzle-orm";
import { Effect } from "effect";
import type { DataLossIdentity } from "#/modules/runtime/data-loss-identity";
import {
  toMachineRemoveAttemptView,
  type MachineRemoveAttemptContext,
  type MachineRemoveCompletion,
} from "#/modules/machines/machine-removal";
import { Database, sqlErrorFrom } from "#/server/database.server";
import { Conflict } from "#/server/public-error";
import { machineRemoveAttempt as schemaMachineRemoveAttempt } from "#/modules/machines/tables";

type Attempt = typeof schemaMachineRemoveAttempt.$inferSelect;

const MACHINE_REMOVE_UNIQUE_CONSTRAINTS = new Set([
  "machine_remove_attempt_inngest_run_uidx",
  "machine_remove_attempt_one_active_org_machine_idx",
  "machine_remove_attempt_approval_uidx",
]);

export function isMachineRemoveUniqueViolation(cause: unknown) {
  const sqlError = sqlErrorFrom(cause);
  return (
    sqlError !== undefined &&
    sqlError.reason._tag === "UniqueViolation" &&
    MACHINE_REMOVE_UNIQUE_CONSTRAINTS.has(sqlError.reason.constraint)
  );
}

export function machineRemovalInProgress() {
  return new Conflict({
    userFacing: true,
    message: "This Server is already being forgotten. It disappears from `ployz server ls` when the forget succeeds.",
  });
}

export const hasActiveMachineRemoveAttempt = Effect.fn(
  "MachineRemovalRepository.hasActiveAttempt",
)(function* (organizationId: string, machineId: MachineId) {
  const { drizzle } = yield* Database;
  const [active] = yield* drizzle
    .select({ id: schemaMachineRemoveAttempt.id })
    .from(schemaMachineRemoveAttempt)
    .where(and(
      eq(schemaMachineRemoveAttempt.organizationId, organizationId),
      eq(schemaMachineRemoveAttempt.machineId, machineId),
      sql`${schemaMachineRemoveAttempt.state} in ('pending', 'running')`,
    ))
    .limit(1);
  return active !== undefined;
});

export const loadMachineRemoveApproval = Effect.fn("MachineRemovalRepository.loadApproval")(function* (attemptId: string) {
  const { drizzle } = yield* Database;
  const [attempt] = yield* drizzle.select({ approval: schemaMachineRemoveAttempt.approval }).from(schemaMachineRemoveAttempt)
    .where(eq(schemaMachineRemoveAttempt.id, attemptId));
  return attempt?.approval ?? null;
});

function toContext(attempt: Attempt): MachineRemoveAttemptContext {
  return {
    id: attempt.id,
    organizationId: attempt.organizationId,
    machineId: attempt.machineId,
    state: attempt.state,
    inngestRunId: attempt.inngestRunId,
    confirmDataLoss: attempt.confirmDataLoss,
  };
}

function completionValues(completion: MachineRemoveCompletion, now: Date) {
  switch (completion.state) {
    case "succeeded":
      return {
        state: "succeeded" as const,
        result: completion.result,
        missingIdentities: null,
        failureCode: null,
        failureMessage: null,
        terminalAt: now,
        updatedAt: now,
      };
    case "failed":
    case "cancelled":
      return {
        state: completion.state,
        missingIdentities: null,
        failureCode: completion.failureCode,
        failureMessage: completion.failureMessage,
        terminalAt: now,
        updatedAt: now,
      };
    case "missing_identities":
      return {
        state: "missing_identities" as const,
        missingIdentities: completion.identities,
        failureCode: null,
        failureMessage: null,
        terminalAt: now,
        updatedAt: now,
      };
    default: {
      const _exhaustive: never = completion;
      throw new Error(`Unhandled machine remove completion: ${_exhaustive}`);
    }
  }
}

export const loadMachineRemoveAttempt = Effect.fn(
  "MachineRemovalRepository.loadAttempt",
)(function* (attemptId: string) {
  const { drizzle } = yield* Database;
  const [attempt] = yield* drizzle
    .select()
    .from(schemaMachineRemoveAttempt)
    .where(eq(schemaMachineRemoveAttempt.id, attemptId))
    .limit(1);
  return attempt ? toContext(attempt) : null;
});

export const loadMachineRemoveAttemptByRun = Effect.fn(
  "MachineRemovalRepository.loadAttemptByRun",
)(function* (inngestRunId: string) {
  const { drizzle } = yield* Database;
  const [attempt] = yield* drizzle
    .select()
    .from(schemaMachineRemoveAttempt)
    .where(eq(schemaMachineRemoveAttempt.inngestRunId, inngestRunId))
    .limit(1);
  return attempt ? toContext(attempt) : null;
});

export const loadAuthorizedMachineRemoveAttempt = Effect.fn(
  "MachineRemovalRepository.loadAuthorized",
)(function* (input: { attemptId: string; organizationId: string }) {
  const { drizzle } = yield* Database;
  const [attempt] = yield* drizzle
    .select()
    .from(schemaMachineRemoveAttempt)
    .where(
      and(
        eq(schemaMachineRemoveAttempt.id, input.attemptId),
        eq(schemaMachineRemoveAttempt.organizationId, input.organizationId),
      ),
    )
    .limit(1);
  return attempt ? toMachineRemoveAttemptView(attempt) : null;
});

export const requestMachineRemoveAttempt = Effect.fn(
  "MachineRemovalRepository.request",
)(function* (input: {
  organizationId: string;
  requestedByUserId: string;
  machineId: MachineId;
  confirmDataLoss: DataLossIdentity[];
  id?: string;
  /** The name the caller showed for the Server, which its run keeps; null when it showed none. */
  serverName: MachineName | null;
  /** A passkey's or Device's approval of this Server's removal, which the Server that forgets it asks for. */
  approval?: Signed | null;
}) {
  const { drizzle } = yield* Database;
  const [attempt] = yield* drizzle
    .insert(schemaMachineRemoveAttempt)
    .values({
      id: input.id,
      organizationId: input.organizationId,
      requestedByUserId: input.requestedByUserId,
      machineId: input.machineId,
      serverName: input.serverName || null,
      confirmDataLoss: input.confirmDataLoss,
      approval: input.approval ?? null,
      // Every removal is a Forget now; a Cloud rolled back to before that reads this, and so never resets the Server.
      noReset: true,
      state: "pending",
    })
    .returning()
    .pipe(
      Effect.catchIf(isMachineRemoveUniqueViolation, machineRemovalInProgress),
    );
  if (!attempt) {
    return yield* Effect.die(
      new Error("Machine remove insert returned no row."),
    );
  }
  return toMachineRemoveAttemptView(attempt);
});

/**
 * Stamps each ask of the Server to leave, right before it goes, keeping the first ask's time. False when the attempt
 * is no longer this run's running attempt: it finished, was cancelled or failed, or another run claimed it, so this
 * run must not ask at all.
 */
export const markOwnedMachineRemoveSent = Effect.fn(
  "MachineRemovalRepository.markOwnedSent",
)(function* (input: { attemptId: string; inngestRunId: string }) {
  const { drizzle } = yield* Database;
  const marked = yield* drizzle
    .update(schemaMachineRemoveAttempt)
    .set({ removeSentAt: sql`coalesce(${schemaMachineRemoveAttempt.removeSentAt}, now())` })
    .where(
      and(
        eq(schemaMachineRemoveAttempt.id, input.attemptId),
        eq(schemaMachineRemoveAttempt.state, "running"),
        eq(schemaMachineRemoveAttempt.inngestRunId, input.inngestRunId),
      ),
    )
    .returning({ id: schemaMachineRemoveAttempt.id });
  return marked.length > 0;
});

export const claimMachineRemoveAttempt = Effect.fn(
  "MachineRemovalRepository.claim",
)(function* (input: {
  attemptId: string;
  inngestRunId: string;
  now?: Date;
}) {
  const now = input.now ?? new Date();
  const { transaction } = yield* Database;
  return yield* transaction(
    Effect.gen(function* () {
      const { drizzle } = yield* Database;
      const [claimed] = yield* drizzle
        .update(schemaMachineRemoveAttempt)
        .set({
          state: "running",
          inngestRunId: input.inngestRunId,
          startedAt: now,
          updatedAt: now,
        })
        .where(
          and(
            eq(schemaMachineRemoveAttempt.id, input.attemptId),
            eq(schemaMachineRemoveAttempt.state, "pending"),
            isNull(schemaMachineRemoveAttempt.inngestRunId),
          ),
        )
        .returning();
      if (claimed) {
        return { kind: "claimed" as const, attempt: toContext(claimed) };
      }

      const [existing] = yield* drizzle
        .select()
        .from(schemaMachineRemoveAttempt)
        .where(eq(schemaMachineRemoveAttempt.id, input.attemptId))
        .limit(1);
      if (existing?.inngestRunId === input.inngestRunId) {
        return { kind: "replayed" as const, attempt: toContext(existing) };
      }
      return yield* new Conflict({
        message: "Machine remove has another workflow owner.",
      });
    }),
  ).pipe(
    Effect.catchIf(isMachineRemoveUniqueViolation, () =>
      new Conflict({ message: "A machine remove is already in progress." }),
    ),
  );
});

export const completeMachineRemoveAttempt = Effect.fn(
  "MachineRemovalRepository.complete",
)(function* (input: {
  attemptId: string;
  inngestRunId: string;
  completion: MachineRemoveCompletion;
  now?: Date;
}) {
  const now = input.now ?? new Date();
  const { transaction } = yield* Database;
  return yield* transaction(
    Effect.gen(function* () {
      const { drizzle } = yield* Database;
      const [updated] = yield* drizzle
        .update(schemaMachineRemoveAttempt)
        .set(completionValues(input.completion, now))
        .where(
          and(
            eq(schemaMachineRemoveAttempt.id, input.attemptId),
            eq(schemaMachineRemoveAttempt.state, "running"),
            eq(schemaMachineRemoveAttempt.inngestRunId, input.inngestRunId),
          ),
        )
        .returning();
      if (updated) return toContext(updated);

      const [existing] = yield* drizzle
        .select()
        .from(schemaMachineRemoveAttempt)
        .where(eq(schemaMachineRemoveAttempt.id, input.attemptId))
        .limit(1);
      if (
        existing &&
        existing.inngestRunId === input.inngestRunId &&
        existing.state === input.completion.state
      ) {
        return toContext(existing);
      }
      return yield* new Conflict({
        message: "Machine remove completion lost workflow ownership.",
      });
    }),
  );
});
