import "@tanstack/react-start/server-only";
import { and, desc, eq, gt, isNotNull, isNull, or, sql } from "drizzle-orm";
import { Effect } from "effect";
import { checkedNow } from "#/db/tables";
import { sha256Hex } from "#/lib/hash.server";
import type { SetupReport } from "#/modules/machines/enrollment";
import { machineEnrollmentToken } from "#/modules/machines/tables";
import { Database } from "#/server/database.server";
import { NotFound } from "#/server/public-error";
import { type SetupFailure, setupFailure } from "./setup-failure";

const ADDS_SHOWN = 20;

/** A failed report replaces the token's last failure; a successful one clears it. */
export const keepSetupOutcome = Effect.fn("SetupFailure.keep")(function* (tokenId: string, report: SetupReport, at: Date) {
  const { drizzle } = yield* Database;
  yield* drizzle.update(machineEnrollmentToken)
    .set({ setupFailure: report.outcome === "failed" ? setupFailure(report, at) : null, updatedAt: sql`now()` })
    .where(eq(machineEnrollmentToken.id, tokenId));
});

/** A run of the install line began with `token`, so the failure of the run before it no longer stands. */
export const recordSetupStarted = Effect.fn("SetupFailure.started")(function* (token: string) {
  const { drizzle } = yield* Database;
  const started = yield* drizzle.update(machineEnrollmentToken)
    .set({ setupStartedAt: sql`now()`, setupFailure: null, updatedAt: sql`now()` })
    .where(and(
      eq(machineEnrollmentToken.tokenHash, sha256Hex(token)),
      isNull(machineEnrollmentToken.joinedMachineId),
      gt(machineEnrollmentToken.expiresAt, checkedNow()),
    ))
    .returning({ id: machineEnrollmentToken.id });
  if (started.length === 0) return yield* new NotFound({ message: "Enrollment not found." });
});

const unixSeconds = (at: Date | string) => Math.floor(new Date(at).getTime() / 1000);

/** A failure as the CLI and agents read it, its time in Unix seconds. */
export function setupFailureWire(failure: SetupFailure) {
  return { at: unixSeconds(failure.at), step: failure.step, error: failure.error, blockers: failure.blockers, fix: failure.fix };
}

/**
 * The Organization's Servers a live token shows are being added: a Server traded an install code for it, claimed it,
 * or started or failed a run with it. Newest first.
 */
export const readServersBeingAdded = Effect.fn("SetupFailure.adding")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({
    id: machineEnrollmentToken.id,
    name: machineEnrollmentToken.claimedName,
    createdAt: machineEnrollmentToken.createdAt,
    claimedAt: machineEnrollmentToken.claimedAt,
    failure: machineEnrollmentToken.setupFailure,
  })
    .from(machineEnrollmentToken)
    .where(and(
      eq(machineEnrollmentToken.organizationId, organizationId),
      isNull(machineEnrollmentToken.joinedMachineId),
      gt(machineEnrollmentToken.expiresAt, checkedNow()),
      or(
        isNotNull(machineEnrollmentToken.installCodeId),
        isNotNull(machineEnrollmentToken.claimedAt),
        isNotNull(machineEnrollmentToken.setupStartedAt),
        isNotNull(machineEnrollmentToken.setupFailure),
      ),
    ))
    .orderBy(desc(machineEnrollmentToken.createdAt))
    .limit(ADDS_SHOWN);
  return rows.map((row) => ({
    enrollment: row.id,
    name: row.name,
    since: unixSeconds(row.createdAt),
    step: row.claimedAt === null ? "installing" as const : "joining" as const,
    failure: row.failure === null ? null : setupFailureWire(row.failure),
  }));
});

export type ServerBeingAdded = Effect.Success<ReturnType<typeof readServersBeingAdded>>[number];
