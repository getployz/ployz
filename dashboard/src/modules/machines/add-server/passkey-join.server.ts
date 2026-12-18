import "@tanstack/react-start/server-only";
import type { FirstKeyHint, JoinApproval, MachineId, PendingJoins, Signed } from "@ployz/sdk";
import { and, eq, gt, isNotNull, isNull, max } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { checkedNow } from "#/db/tables";
import { rustMachineIdSchema } from "#/lib/schema";
import type { Actor } from "#/modules/identity/actor";
import { CLUSTER_UNREACHABLE } from "#/modules/machines/enrollment.server";
import { joinCode } from "#/modules/machines/join-code.server";
import { machineEnrollmentToken } from "#/modules/machines/tables";
import { requireAccess } from "#/modules/organization/access.server";
import { ownPasskeys } from "#/modules/passkeys/passkeys.server";
import { currentFounder } from "#/modules/runtime/connections.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { rpcErrorMessage } from "#/modules/runtime/ployz.server";
import { organizationPairing } from "#/modules/runtime/tables";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { Conflict, Validation } from "#/server/public-error";

/** A join waiting for a person's approval, as the page shows it. */
export type PendingJoin = {
  readonly join: JoinApproval;
  /** The code `ployz device approve --join` takes. */
  readonly code: string;
  /** The key the Server trusts from its install command, when it said: only that key's approval lets it in. */
  readonly expected: FirstKeyHint | null;
  /** This person's passkey the Server waits for. Null when it waits for no key it named, or for someone else's. */
  readonly credentialId: string | null;
  readonly cliApproving: boolean;
};

type ReadJoins = { readonly kind: "unanswered" } | { readonly kind: "pending"; readonly joins: readonly PendingJoin[] };

const UNANSWERED: ReadJoins = { kind: "unanswered" };
const answered = (joins: readonly PendingJoin[]): ReadJoins => ({ kind: "pending", joins });

/** Read the drafting Servers for live claims. Use the default entry for claims without a known drafter. */
export const pendingPasskeyJoins = Effect.fn("PasskeyJoin.pending")(function* (actor: Actor, input: { readonly organizationSlug: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:add");
  const read = yield* readPendingJoins(actor, organization.id);
  const none: readonly PendingJoin[] = [];
  return read.kind === "pending" ? read.joins : none;
});

export const readPendingJoins = Effect.fn("PasskeyJoin.read")(function* (actor: Actor, organizationId: string) {
  if (import.meta.env.DEV && (yield* AppConfig).verify.runtime) {
    return answered((yield* Effect.promise(() => import("#/modules/machines/add-server/pending-joins.verify-fixture"))).verifyPendingJoins());
  }
  const pairing = yield* currentFounder(organizationId);
  if (!pairing?.founder) return UNANSWERED;
  const { drizzle } = yield* Database;
  const claims = yield* drizzle.select({
    guest: machineEnrollmentToken.claimedMachineId,
    drafter: machineEnrollmentToken.joinDrafter,
  }).from(machineEnrollmentToken).where(liveClaim(organizationId)).orderBy(machineEnrollmentToken.claimedAt);
  const drafters = new Map<MachineId, MachineId>();
  const entries = new Set<MachineId | null>();
  for (const { guest, drafter } of claims) {
    if (!drafter) entries.add(null);
    else if (guest && drafter.generation === pairing.generation) {
      entries.add(drafter.machineId);
      drafters.set(guest, drafter.machineId);
    }
  }
  if (!entries.size) entries.add(null);

  const runtime = yield* OrganizationRuntime;
  const replies = yield* Effect.forEach(entries, (entry) => Effect.scoped(Effect.gen(function* () {
    const session = yield* runtime.open(organizationId, entry === null ? undefined : { only: entry });
    if (session.status !== "connected") return null;
    return yield* session.connected.pendingJoins();
  })).pipe(Effect.catch((error) => Effect.logWarning("Could not read the joins waiting for approval.", error).pipe(Effect.as(null)))),
  { concurrency: 4 });
  const pending = replies.filter((reply): reply is PendingJoins => reply !== null);
  if (!pending.length) return UNANSWERED;
  if (pending.every((reply) => !reply.joins.length)) return answered([]);
  const own = new Map((yield* ownPasskeys(actor.userId)).map((row) => [row.code, row.credentialId]));
  const joins = new Map<MachineId, PendingJoin>();
  for (const reply of pending) {
    for (const join of reply.joins) {
      const drafter = drafters.get(join.machine.id);
      if (drafter && join.admitting_machines[0] !== drafter) continue;
      const expected = reply.first_keys?.[join.machine.id] ?? null;
      joins.set(join.machine.id, {
        join,
        code: joinCode(join.machine.id, join.machine.public_key, join.machine.waypost_key),
        expected,
        credentialId: expected?.kind === "passkey" ? own.get(expected.code) ?? null : null,
        cliApproving: reply.cli_approving?.includes(join.machine.id) ?? false,
      });
    }
  }
  return answered([...joins.values()]);
});

const liveClaim = (organizationId: string) => and(
  eq(machineEnrollmentToken.organizationId, organizationId),
  isNotNull(machineEnrollmentToken.claimedAt),
  isNull(machineEnrollmentToken.joinedMachineId),
  gt(machineEnrollmentToken.expiresAt, checkedNow()),
);

export const claimsLiveUntil = Effect.fn("PasskeyJoin.claimsLiveUntil")(function* (actor: Actor, input: { readonly organizationSlug: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:add");
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ until: max(machineEnrollmentToken.expiresAt) }).from(machineEnrollmentToken)
    .innerJoin(organizationPairing, eq(organizationPairing.organizationId, machineEnrollmentToken.organizationId))
    .where(and(
      liveClaim(organization.id),
      isNotNull(organizationPairing.founderMachineId),
      isNull(organizationPairing.removalStartedAt),
    ));
  return row?.until ?? null;
});

const isEnvelope = Schema.is(Schema.Struct({ body: Schema.String, signatures: Schema.Array(Schema.Unknown) }));
const decodeApproval = Schema.decodeUnknownEffect(Schema.fromJsonString(Schema.declare<Signed>((value): value is Signed => isEnvelope(value))));
const decodeEntry = Schema.decodeUnknownEffect(Schema.fromJsonString(Schema.Struct({ admitting_machines: Schema.Tuple([rustMachineIdSchema]) })));
const invalidApproval = () => new Validation({ message: "That approval didn't read. Try again.", userFacing: true });

/** Relay the signed approval to the named Server. That Server verifies the passkey and the join. */
export const approvePasskeyJoin = Effect.fn("PasskeyJoin.approve")(function* (actor: Actor, input: { readonly organizationSlug: string; readonly approval: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:add");
  const approval = yield* decodeApproval(input.approval).pipe(Effect.mapError(invalidApproval));
  const { admitting_machines: [only] } = yield* decodeEntry(approval.body).pipe(Effect.mapError(invalidApproval));
  const session = yield* (yield* OrganizationRuntime).open(organization.id, { only });
  if (session.status !== "connected") return yield* new Conflict({ message: CLUSTER_UNREACHABLE, userFacing: true });
  yield* session.connected.approveJoin(approval).pipe(Effect.mapError((error) => new Conflict({
    message: rpcErrorMessage(error) ?? "Your servers didn't take this approval. Try again.",
    userFacing: true,
  })));
}, Effect.scoped);
