import "@tanstack/react-start/server-only";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { organization as organizationTable } from "#/modules/organization/tables";
import { currentFounder } from "#/modules/runtime/connections.server";
import { firstRuntimeRows } from "#/modules/runtime/organization-runtime.server";
import { awaitedSealingKey } from "#/modules/sealing/awaited-key";
import { readSealedValues } from "#/modules/sealing/sealed-values.server";
import { backfillClusterSealingKey, handleSealingBackfillReport } from "#/modules/sealing/sealing-backfill.server";
import { forgetOrganizationSealingKey, readOrganizationSealingKey } from "#/modules/sealing/sealing-key.server";
import { Database } from "#/server/database.server";
import { Conflict, Unavailable, Validation } from "#/server/public-error";

const UNANSWERED = "Your servers didn't answer. Try again.";

const readAwaitedKey = Effect.fn("StartFresh.awaitedKey")(function* (organizationId: string) {
  const rows = yield* firstRuntimeRows(organizationId).pipe(
    Effect.mapError((cause) => new Unavailable({ message: UNANSWERED, userFacing: true, cause })),
  );
  return rows === null ? null : awaitedSealingKey(rows.machines.map(({ machine }) => machine.runtime.sealing));
});

const organizationName = Effect.fn("StartFresh.organizationName")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ name: organizationTable.name }).from(organizationTable).where(eq(organizationTable.id, organizationId));
  return row?.name ?? "";
});

/**
 * What Start fresh's dialog shows: the Organization's name, typed to confirm, the key the Cluster waits for, and every
 * Sealed value it would leave unreadable.
 */
export const readStartFresh = Effect.fn("StartFresh.read")(function* (actor: Actor, organizationSlug: string) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "servers:remove");
  const [name, awaits, values] = yield* Effect.all(
    [organizationName(organization.id), readAwaitedKey(organization.id), readSealedValues(organization.id)], { concurrency: 3 },
  );
  return { name, awaits, values };
});

/**
 * Start fresh: for a Cluster that waits for a Sealing Key nobody can recover. Cloud forgets the Organization's key, its
 * backup and the pairing's recorded key, then has the first Server make a new key in place of the awaited one and share
 * it. Values sealed to the old key stay unreadable until re-entered. Retrying after a failure starts over.
 */
export const startFresh = Effect.fn("StartFresh.start")(function* (actor: Actor, input: {
  readonly organizationSlug: string;
  readonly confirmation: string;
}) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:remove");
  const organizationId = organization.id;
  const name = yield* organizationName(organizationId);
  if (name === "" || input.confirmation !== name) {
    return yield* new Validation({ message: `Type ${name} to confirm.`, field: "confirmation", userFacing: true });
  }
  const pairing = yield* currentFounder(organizationId);
  if (pairing === null || pairing.founder === null) {
    return yield* new Conflict({ message: "Add a server first.", userFacing: true });
  }
  const replaces = yield* readAwaitedKey(organizationId);
  if (replaces === null) {
    return yield* new Conflict({ message: "Your servers aren't waiting for recovery.", reason: "not_awaiting", userFacing: true });
  }
  const database = yield* Database;
  yield* database.transaction(forgetOrganizationSealingKey(organizationId, pairing.generation));
  yield* Effect.logWarning("Start fresh forgot the Organization's Sealing Key.").pipe(
    Effect.annotateLogs({ organizationId, replaces, userId: actor.userId }),
  );
  const target = { clusterKey: pairing.generation, founder: pairing.founder, throughFounder: true };
  const report = yield* backfillClusterSealingKey(organizationId, { expected: null, generator: pairing.founder, replaces }, target).pipe(
    Effect.mapError((cause) => new Unavailable({ message: UNANSWERED, userFacing: true, cause })),
  );
  if (report === null) return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
  yield* handleSealingBackfillReport(organizationId, target, report);
  if (report.result !== "distributed") {
    return yield* new Unavailable({ message: "Your servers didn't make a new key. Try again.", reason: report.result, userFacing: true });
  }
  return { publicKey: report.public_key };
});

/** Whether a recovery backup holds the Organization's Sealing Key, for the banner that asks for one. */
export const readRecoveryBackupState = Effect.fn("StartFresh.readBackup")(function* (actor: Actor, organizationSlug: string) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "servers:operate");
  const stored = yield* readOrganizationSealingKey(organization.id);
  return { backup: stored?.recoveryBlob != null };
});
