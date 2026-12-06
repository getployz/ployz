import "@tanstack/react-start/server-only";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { organization as organizationTable } from "#/modules/organization/tables";
import { lockWitnessedPairing } from "#/modules/machines/pairing-release.server";
import { currentFounder } from "#/modules/runtime/connections.server";
import { firstRuntimeRows } from "#/modules/runtime/organization-runtime.server";
import { awaitedSealingKey } from "#/modules/sealing/awaited-key";
import { readSealedValues } from "#/modules/sealing/sealed-values.server";
import { readSealingPublicKey } from "#/modules/sealing/sealing-key-read.server";
import { backfillClusterSealingKey, handleSealingBackfillReport } from "#/modules/sealing/sealing-backfill.server";
import { forgetClusterSealingKey, forgetOrganizationSealingKey, readOrganizationSealingKey } from "#/modules/sealing/sealing-key.server";
import { Database } from "#/server/database.server";
import { Conflict, Unavailable, Validation } from "#/server/public-error";

const UNANSWERED = "Your servers didn't answer. Try again.";

const readAwaitedKey = Effect.fn("StartFresh.awaitedKey")(function* (organizationId: string) {
  const rows = yield* firstRuntimeRows(organizationId).pipe(
    Effect.mapError((cause) => new Unavailable({ message: UNANSWERED, userFacing: true, cause })),
  );
  if (rows === null) return null;
  const sealings = rows.machines.map(({ machine }) => machine.runtime.sealing);
  return awaitedSealingKey(sealings) ?? (yield* unfinishedReplacement(organizationId, sealings));
});

/** The key Cloud still records after the Servers took another one, as when a Start fresh lost its answer. */
const unfinishedReplacement = Effect.fn("StartFresh.unfinished")(function* (
  organizationId: string, sealings: readonly ({ readonly kind: string; readonly public_key?: string } | null | undefined)[],
) {
  const held = new Set(sealings.flatMap((sealing) => sealing?.kind === "held" && sealing.public_key !== undefined ? [sealing.public_key] : []));
  const [key] = held;
  if (held.size !== 1 || key === undefined) return null;
  const pairing = yield* currentFounder(organizationId);
  if (pairing === null) return null;
  const recorded = [yield* readSealingPublicKey(organizationId, pairing.generation), (yield* readOrganizationSealingKey(organizationId))?.publicKey];
  return recorded.find((other) => other !== undefined && other !== key) ?? null;
});

const organizationName = Effect.fn("StartFresh.organizationName")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ name: organizationTable.name }).from(organizationTable).where(eq(organizationTable.id, organizationId));
  return row?.name ?? "";
});

export const readStartFresh = Effect.fn("StartFresh.read")(function* (actor: Actor, organizationSlug: string) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "servers:remove");
  const [name, awaits, values] = yield* Effect.all(
    [organizationName(organization.id), readAwaitedKey(organization.id), readSealedValues(organization.id)], { concurrency: 3 },
  );
  return { name, awaits, values };
});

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
  const target = { clusterKey: pairing.generation, founder: pairing.founder, throughFounder: true };
  const report = yield* backfillClusterSealingKey(organizationId, { expected: null, generator: pairing.founder, replaces }, target).pipe(
    Effect.mapError((cause) => new Unavailable({ message: UNANSWERED, userFacing: true, cause })),
  );
  if (report === null) return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
  if (report.result !== "distributed") {
    yield* handleSealingBackfillReport(organizationId, target, report);
    return yield* new Unavailable({ message: "Your servers didn't make a new key. Try again.", reason: report.result, userFacing: true });
  }
  if (report.public_key === replaces) {
    return yield* new Conflict({ message: "Your servers aren't waiting for recovery.", reason: "not_awaiting", userFacing: true });
  }
  const database = yield* Database;
  const current = yield* database.transaction(Effect.gen(function* () {
    if ((yield* lockWitnessedPairing(organizationId, pairing.generation)).kind !== "witnessed") return false;
    yield* forgetOrganizationSealingKey(organizationId, replaces);
    yield* forgetClusterSealingKey(organizationId, pairing.generation, replaces);
    yield* handleSealingBackfillReport(organizationId, target, report);
    return true;
  }));
  if (!current) return yield* new Unavailable({ message: "Your servers didn't make a new key. Try again.", reason: "refounded", userFacing: true });
  yield* Effect.logWarning("Start fresh forgot the Organization's Sealing Key.").pipe(
    Effect.annotateLogs({ organizationId, replaces, publicKey: report.public_key, userId: actor.userId }),
  );
  return { publicKey: report.public_key };
});

export const readRecoveryBackupState = Effect.fn("StartFresh.readBackup")(function* (actor: Actor, organizationSlug: string) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "servers:operate");
  const stored = yield* readOrganizationSealingKey(organization.id);
  const awaits = yield* readAwaitedKey(organization.id).pipe(Effect.orElseSucceed(() => null));
  return { backup: stored?.recoveryBlob != null, awaits: awaits !== null };
});
