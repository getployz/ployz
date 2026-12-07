import "@tanstack/react-start/server-only";
import type { MachineId, PasskeyAssertion, Signed } from "@ployz/sdk";
import { and, eq, sql } from "drizzle-orm";
import { Effect, Schema } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { refusalWords } from "#/modules/machines/server-web-traffic.server";
import { requireAccess } from "#/modules/organization/access.server";
import type { Permission } from "#/modules/organization/permissions";
import { copiedPasskeyCodes, entryTrust, ownPasskeys, trustedPasskeys } from "#/modules/passkeys/passkeys.server";
import { organizationPasskeyCopy, passkey } from "#/modules/passkeys/tables";
import { currentFounder } from "#/modules/runtime/connections.server";
import { type ClusterOutOfTime, clusterRead, firstRuntimeRows, OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSdkError } from "#/modules/runtime/ployz.server";
import { awaitedSealingKey, heldSealingKey } from "#/modules/sealing/awaited-key";
import { Database } from "#/server/database.server";
import { Conflict, Unavailable, Validation } from "#/server/public-error";

const UNANSWERED = "Your servers didn't answer. Try again.";
const NOT_AWAITING = "Your servers aren't waiting for recovery.";
const COPY = /^[A-Za-z0-9+/]{107}=$/;

const DeclarationBody = Schema.fromJsonString(Schema.Struct({ passkey: Schema.String, sealing_key: Schema.String }));

const refused = <A, R>(call: Effect.Effect<A, PloyzSdkError, R>) =>
  call.pipe(Effect.mapError((error) => new Unavailable({ message: refusalWords(error), userFacing: true, cause: error })));

const outOfTime = <A, E, R>(call: Effect.Effect<A, E | ClusterOutOfTime, R>) =>
  call.pipe(Effect.catchTag("ClusterOutOfTime", (cause) => Effect.fail(new Unavailable({ message: UNANSWERED, userFacing: true, cause }))));

const signedBy = (body: string, assertion: PasskeyAssertion): Signed => ({ body, signatures: [], assertions: [{ ...assertion }] });

const memberOf = Effect.fn("PasskeyCopy.member")(function* (actor: Actor, organizationSlug: string, permission: Permission) {
  const access = yield* requireAccess(actor, organizationSlug, permission);
  return access.kind === "member" ? access.organization.id : null;
});

const runtimeMachines = Effect.fn("PasskeyCopy.runtimeMachines")(function* (organizationId: string) {
  const rows = yield* firstRuntimeRows(organizationId).pipe(
    Effect.mapError((cause) => new Unavailable({ message: UNANSWERED, userFacing: true, cause })),
  );
  return rows?.machines.map(({ machine }) => machine) ?? [];
});

export const readPasskeyCopySetup = Effect.fn("PasskeyCopy.readSetup")(function* (actor: Actor, organizationSlug: string) {
  const organizationId = yield* memberOf(actor, organizationSlug, "servers:read");
  if (organizationId === null) return null;
  const machines = yield* runtimeMachines(organizationId);
  const sealingKey = heldSealingKey(machines.map((machine) => machine.runtime.sealing));
  if (sealingKey === null) return null;
  const holders = new Set<string>(machines.filter(({ runtime }) => runtime.sealing?.kind === "held").map(({ id }) => id));
  const copied = yield* copiedPasskeyCodes(organizationId, actor.userId, sealingKey);
  const missing = (yield* ownPasskeys(actor.userId)).filter(({ code }) => !copied.has(code));
  if (missing.length === 0) return null;
  const trusted = ((yield* trustedPasskeys(organizationId)) ?? [])
    .filter(({ id }) => id !== null && holders.has(id))
    .flatMap(({ passkeys }) => passkeys?.map(({ code }) => code) ?? []);
  const passkeys = missing.filter(({ code }) => trusted.includes(code)).map(({ code, credentialId }) => ({ code, credentialId }));
  return passkeys.length === 0 ? null : { organizationId, sealingKey, passkeys };
});

export const wrapPasskeyCopy = Effect.fn("PasskeyCopy.wrap")(function* (actor: Actor, input: {
  readonly organizationSlug: string;
  readonly body: string;
  readonly assertion: PasskeyAssertion;
}) {
  const organizationId = yield* memberOf(actor, input.organizationSlug, "servers:read");
  if (organizationId === null) return yield* new Validation({ message: "Only a member of the Organization has passkeys here.", userFacing: true });
  const declared = yield* Schema.decodeUnknownEffect(DeclarationBody)(input.body).pipe(
    Effect.mapError(() => new Validation({ message: "That declaration didn't read.", userFacing: true })),
  );
  const own = (yield* ownPasskeys(actor.userId)).find(({ credentialId }) => credentialId === declared.passkey);
  if (own === undefined || input.assertion.credential_id !== declared.passkey) {
    return yield* new Validation({ message: "That passkey isn't yours.", userFacing: true });
  }
  const machines = yield* runtimeMachines(organizationId);
  if (heldSealingKey(machines.map((machine) => machine.runtime.sealing)) !== declared.sealing_key) {
    return yield* new Conflict({ message: "Your servers hold another key.", userFacing: true });
  }
  const holders = machines.filter((machine) => machine.runtime.sealing?.kind === "held").map(({ id }) => id);
  if (holders.length === 0) return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
  const wrapped = yield* Effect.scoped(Effect.gen(function* () {
    const session = yield* (yield* OrganizationRuntime).open(organizationId);
    if (session.status !== "connected") return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
    const wrap = (holder: MachineId) => session.connected.wrapSealingKeyForPasskey(holder, { declaration: signedBy(input.body, input.assertion) })
      .pipe(refused, clusterRead, outOfTime);
    return yield* Effect.firstSuccessOf(holders.map(wrap));
  }));
  if (!COPY.test(wrapped.copy)) return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
  const { drizzle } = yield* Database;
  yield* drizzle.insert(organizationPasskeyCopy).values({
    organizationId, userId: actor.userId, passkeyCode: own.code, sealingPublicKey: declared.sealing_key, copy: wrapped.copy,
  }).onConflictDoUpdate({
    target: [organizationPasskeyCopy.userId, organizationPasskeyCopy.passkeyCode, organizationPasskeyCopy.sealingPublicKey],
    set: { organizationId, copy: wrapped.copy, createdAt: sql`now()` },
  });
  yield* Effect.logInfo("A passkey now holds a copy of the Organization's Sealing Key.")
    .pipe(Effect.annotateLogs({ organizationId, passkey: own.code, sealingPublicKey: declared.sealing_key, userId: actor.userId }));
});

const awaitingFounder = Effect.fn("PasskeyCopy.awaitingFounder")(function* (organizationId: string) {
  const machines = yield* runtimeMachines(organizationId);
  const sealingKey = awaitedSealingKey(machines.map((machine) => machine.runtime.sealing));
  const founder = (yield* currentFounder(organizationId))?.founder ?? null;
  const machine = machines.find(({ id }) => id === founder);
  if (sealingKey === null || machine === undefined) return null;
  const sealing = machine.runtime.sealing;
  if (sealing?.kind !== "awaits_recovery" || sealing.public_key !== sealingKey) return null;
  return { machine: machine.id, wireguardKey: machine.public_key, sealingKey };
});

export const readPasskeyRecovery = Effect.fn("PasskeyCopy.readRecovery")(function* (actor: Actor, organizationSlug: string) {
  const organizationId = yield* memberOf(actor, organizationSlug, "servers:operate");
  if (organizationId === null) return null;
  const founder = yield* awaitingFounder(organizationId);
  if (founder === null) return null;
  const { drizzle } = yield* Database;
  const copies = yield* drizzle.select({
    code: organizationPasskeyCopy.passkeyCode, credentialId: passkey.credentialId, copy: organizationPasskeyCopy.copy,
  }).from(organizationPasskeyCopy)
    .innerJoin(passkey, and(eq(passkey.userId, organizationPasskeyCopy.userId), eq(passkey.code, organizationPasskeyCopy.passkeyCode)))
    .where(and(
      eq(organizationPasskeyCopy.organizationId, organizationId), eq(organizationPasskeyCopy.userId, actor.userId),
      eq(organizationPasskeyCopy.sealingPublicKey, founder.sealingKey),
    ));
  const trusted = (yield* entryTrust(organizationId))?.passkeys ?? [];
  const usable = copies.filter(({ code }) => trusted.includes(code));
  return usable.length === 0 ? null : { organizationId, ...founder, copies: usable };
});

export const recoverWithPasskey = Effect.fn("PasskeyCopy.recover")(function* (actor: Actor, input: {
  readonly organizationSlug: string;
  readonly body: string;
  readonly assertion: PasskeyAssertion;
  readonly sealed: string;
}) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const founder = yield* awaitingFounder(organization.id);
  if (founder === null) return yield* new Conflict({ message: NOT_AWAITING, reason: "not_awaiting", userFacing: true });
  const machine: MachineId = founder.machine;
  const recovered = yield* Effect.scoped(Effect.gen(function* () {
    const session = yield* (yield* OrganizationRuntime).open(organization.id, { only: machine });
    if (session.status !== "connected") return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
    return yield* session.connected.recoverSealingKeyWithPasskey(machine, {
      statement: signedBy(input.body, input.assertion), sealed: input.sealed,
    }).pipe(refused, clusterRead, outOfTime);
  }));
  yield* Effect.logWarning("A passkey recovered the Organization's Sealing Key.").pipe(
    Effect.annotateLogs({ organizationId: organization.id, machine, publicKey: recovered.public_key, userId: actor.userId }),
  );
  return { publicKey: recovered.public_key };
});
