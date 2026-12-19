import "@tanstack/react-start/server-only";
import type { MachineId, PasskeyAssertion, Signed } from "@ployz/sdk";
import { deviceCode } from "@ployz/sdk/authority";
import { and, eq, isNull, or, sql } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { DEVICE_KEY } from "#/modules/devices/device-code";
import type { Actor, Caller } from "#/modules/identity/actor";
import { session as signInSession } from "#/modules/identity/tables";
import { refusalWords } from "#/modules/runtime/ployz.server";
import { requireAccess, requireAccessById } from "#/modules/organization/access.server";
import type { Permission } from "#/modules/organization/permissions";
import { copiedHolderCodes, entryTrust, ownPasskeys, trustedPasskeys } from "#/modules/passkeys/passkeys.server";
import { organizationRecoveryCopy, passkey } from "#/modules/passkeys/tables";
import { currentFounder } from "#/modules/runtime/connections.server";
import { type ClusterOutOfTime, clusterRead, firstRuntimeRows, OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSdkError } from "#/modules/runtime/ployz.server";
import { awaitedSealingKey, heldSealingKey } from "#/modules/sealing/awaited-key";
import { keyHolders } from "#/modules/sealing/sealing-holders";
import { bindUserDevice } from "#/modules/key-removal/key-removal.server";
import { Database } from "#/server/database.server";
import { Conflict, Unavailable, Validation } from "#/server/public-error";

const UNANSWERED = "Your servers didn't answer. Try again.";
const NOT_AWAITING = "Your servers aren't waiting for recovery.";
const COPY = /^[A-Za-z0-9+/]{107}=$/;

const DeclarationBody = Schema.fromJsonString(Schema.Struct({
  holder: Schema.Struct({ kind: Schema.Literal("passkey"), credential_id: Schema.String }),
  sealing_key: Schema.String,
}));

const refused = <A, R>(call: Effect.Effect<A, PloyzSdkError, R>) =>
  call.pipe(Effect.mapError((error) => new Unavailable({ message: refusalWords(error), userFacing: true, cause: error })));

const outOfTime = <A, E, R>(call: Effect.Effect<A, E | ClusterOutOfTime, R>) =>
  call.pipe(Effect.catchTag("ClusterOutOfTime", (cause) => Effect.fail(new Unavailable({ message: UNANSWERED, userFacing: true, cause }))));

const copyKey = [
  organizationRecoveryCopy.organizationId, organizationRecoveryCopy.sealingPublicKey,
  organizationRecoveryCopy.holderKind, organizationRecoveryCopy.holderCode,
];

const signedBy = (body: string, assertion: PasskeyAssertion): Signed => ({ body, signatures: [], assertions: [{ ...assertion }] });

const memberOf = Effect.fn("RecoveryCopy.member")(function* (actor: Actor, organizationSlug: string, permission: Permission) {
  const access = yield* requireAccess(actor, organizationSlug, permission);
  return access.kind === "member" ? access.organization.id : null;
});

const runtimeMachines = Effect.fn("RecoveryCopy.runtimeMachines")(function* (organizationId: string) {
  const rows = yield* firstRuntimeRows(organizationId).pipe(
    Effect.mapError((cause) => new Unavailable({ message: UNANSWERED, userFacing: true, cause })),
  );
  return rows?.machines.map(({ machine }) => machine) ?? [];
});

export const readPasskeyCopySetup = Effect.fn("RecoveryCopy.readSetup")(function* (actor: Actor, organizationSlug: string) {
  const organizationId = yield* memberOf(actor, organizationSlug, "servers:read");
  if (organizationId === null) return null;
  const machines = yield* runtimeMachines(organizationId);
  const sealingKey = heldSealingKey(machines.map((machine) => machine.runtime.sealing));
  if (sealingKey === null) return null;
  const holders = new Set<string>(machines.filter(({ runtime }) => runtime.sealing?.kind === "held").map(({ id }) => id));
  const copied = yield* copiedHolderCodes(organizationId, actor.userId, sealingKey, "passkey");
  const missing = (yield* ownPasskeys(actor.userId)).filter(({ code }) => !copied.has(code));
  if (missing.length === 0) return null;
  const trusted = ((yield* trustedPasskeys(organizationId)) ?? [])
    .filter(({ id }) => id !== null && holders.has(id))
    .flatMap(({ passkeys }) => passkeys?.map(({ code }) => code) ?? []);
  const passkeys = missing.filter(({ code }) => trusted.includes(code)).map(({ code, credentialId }) => ({ code, credentialId }));
  return passkeys.length === 0 ? null : { organizationId, sealingKey, passkeys };
});

/** How many Servers and copies hold the Cluster's Sealing Key, as the Servers trust them now. */
export const readKeyHolders = Effect.fn("RecoveryCopy.readHolders")(function* (actor: Actor, organizationSlug: string) {
  const organizationId = yield* memberOf(actor, organizationSlug, "servers:read");
  if (organizationId === null) return null;
  const machines = yield* runtimeMachines(organizationId);
  const sealingKey = heldSealingKey(machines.map((machine) => machine.runtime.sealing));
  if (sealingKey === null) return null;
  const trusted = yield* entryTrust(organizationId);
  if (trusted === null) return null;
  const { drizzle } = yield* Database;
  const cloudCopies = yield* drizzle.select({ kind: organizationRecoveryCopy.holderKind, code: organizationRecoveryCopy.holderCode })
    .from(organizationRecoveryCopy)
    .where(and(eq(organizationRecoveryCopy.organizationId, organizationId), eq(organizationRecoveryCopy.sealingPublicKey, sealingKey)));
  return keyHolders({
    servers: machines.filter(({ runtime }) => runtime.sealing?.kind === "held").length,
    cloudCopies: cloudCopies.flatMap(({ kind, code }) => kind === "passkey" || kind === "device" ? [{ kind, code }] : []),
    trusted,
    serverCopies: trusted.recoveryHolders,
  });
});

export const wrapPasskeyCopy = Effect.fn("RecoveryCopy.wrap")(function* (actor: Actor, input: {
  readonly organizationSlug: string;
  readonly body: string;
  readonly assertion: PasskeyAssertion;
}) {
  const organizationId = yield* memberOf(actor, input.organizationSlug, "servers:read");
  if (organizationId === null) return yield* new Validation({ message: "Only a member of the Organization has passkeys here.", userFacing: true });
  const declared = yield* Schema.decodeUnknownEffect(DeclarationBody)(input.body).pipe(
    Effect.mapError(() => new Validation({ message: "That declaration didn't read.", userFacing: true })),
  );
  const own = (yield* ownPasskeys(actor.userId)).find(({ credentialId }) => credentialId === declared.holder.credential_id);
  if (own === undefined || input.assertion.credential_id !== declared.holder.credential_id) {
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
    const wrap = (holder: MachineId) => session.connected.wrapRecoveryCopy(holder, { declaration: signedBy(input.body, input.assertion) })
      .pipe(refused, clusterRead, outOfTime);
    return yield* Effect.firstSuccessOf(holders.map(wrap));
  }));
  if (!COPY.test(wrapped.copy)) return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
  const { drizzle } = yield* Database;
  yield* drizzle.insert(organizationRecoveryCopy).values({
    organizationId, sealingPublicKey: declared.sealing_key, holderKind: "passkey", holderCode: own.code,
    userId: actor.userId, passkeyCode: own.code, copy: wrapped.copy,
  }).onConflictDoUpdate({ target: copyKey, set: { copy: wrapped.copy, createdAt: sql`now()` } });
  yield* Effect.logInfo("A passkey now holds a copy of the Organization's Sealing Key.")
    .pipe(Effect.annotateLogs({ organizationId, passkey: own.code, sealingPublicKey: declared.sealing_key, userId: actor.userId }));
});

const awaitingFounder = Effect.fn("RecoveryCopy.awaitingFounder")(function* (organizationId: string) {
  const machines = yield* runtimeMachines(organizationId);
  const sealingKey = awaitedSealingKey(machines.map((machine) => machine.runtime.sealing));
  const founder = (yield* currentFounder(organizationId))?.founder ?? null;
  const machine = machines.find(({ id }) => id === founder);
  if (sealingKey === null || machine === undefined) return null;
  const sealing = machine.runtime.sealing;
  if (sealing?.kind !== "awaits_recovery" || sealing.public_key !== sealingKey) return null;
  return { machine: machine.id, wireguardKey: machine.public_key, sealingKey };
});

export const readRecovery = Effect.fn("RecoveryCopy.readRecovery")(function* (actor: Actor, organizationSlug: string) {
  const organizationId = yield* memberOf(actor, organizationSlug, "servers:operate");
  if (organizationId === null) return null;
  const founder = yield* awaitingFounder(organizationId);
  if (founder === null) return null;
  const { drizzle } = yield* Database;
  const held = yield* drizzle.select({
    kind: organizationRecoveryCopy.holderKind, code: organizationRecoveryCopy.holderCode,
    credentialId: passkey.credentialId, copy: organizationRecoveryCopy.copy,
  }).from(organizationRecoveryCopy)
    .leftJoin(passkey, and(eq(passkey.userId, organizationRecoveryCopy.userId), eq(passkey.code, organizationRecoveryCopy.passkeyCode)))
    .where(and(
      eq(organizationRecoveryCopy.organizationId, organizationId), eq(organizationRecoveryCopy.userId, actor.userId),
      eq(organizationRecoveryCopy.sealingPublicKey, founder.sealingKey),
    ));
  if (held.length === 0) return null;
  const trusted = yield* entryTrust(organizationId);
  const copies = held.flatMap(({ kind, code, credentialId, copy }) =>
    kind === "passkey" && credentialId !== null && trusted?.passkeys.includes(code) === true ? [{ code, credentialId, copy }] : []);
  const device = held.some(({ kind, code }) => kind === "device" && trusted?.devices.includes(code) === true);
  return copies.length === 0 && !device ? null : { organizationId, ...founder, copies, device };
});

export const recoverWithPasskey = Effect.fn("RecoveryCopy.recover")(function* (actor: Actor, input: {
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
    return yield* session.connected.recoverWithCopy(machine, {
      statement: signedBy(input.body, input.assertion), sealed: input.sealed,
    }).pipe(refused, clusterRead, outOfTime);
  }));
  yield* Effect.logWarning("A passkey recovered the Organization's Sealing Key.").pipe(
    Effect.annotateLogs({ organizationId: organization.id, machine, publicKey: recovered.public_key, userId: actor.userId }),
  );
  return { publicKey: recovered.public_key };
});

const DEVICE_SEALING = Schema.String.check(Schema.isPattern(/^[A-Za-z0-9+/]{43}=$/));

export const DeviceCopyInput = Schema.Struct({
  device: Schema.String.check(Schema.isPattern(DEVICE_KEY)),
  sealing_public_key: DEVICE_SEALING,
  copy: Schema.String.check(Schema.isPattern(COPY)),
});

export const DeviceCopyQuery = Schema.Struct({
  device: Schema.String.check(Schema.isPattern(DEVICE_KEY)),
  sealing_public_key: DEVICE_SEALING,
});

const bindSessionDevice = Effect.fn("RecoveryCopy.bindSessionDevice")(function* (caller: Caller, key: string) {
  if (caller.credential.kind !== "session") return null;
  const access = yield* requireAccessById(caller, caller.organization.id, "servers:read");
  if (access.kind !== "member") return null;
  const code = deviceCode(key);
  const { drizzle } = yield* Database;
  const [bound] = yield* drizzle.update(signInSession).set({ deviceCode: code, updatedAt: sql`now()` })
    .where(and(
      eq(signInSession.id, caller.credential.id), eq(signInSession.userId, caller.userId),
      or(isNull(signInSession.deviceCode), eq(signInSession.deviceCode, code)),
    ))
    .returning({ id: signInSession.id });
  if (bound !== undefined) yield* bindUserDevice(caller.userId, code);
  return bound === undefined ? null : { organizationId: access.organization.id, sessionId: bound.id, code };
});

export const keepDeviceCopy = Effect.fn("RecoveryCopy.keepDevice")(function* (caller: Caller, input: typeof DeviceCopyInput.Type) {
  const device = yield* bindSessionDevice(caller, input.device);
  if (device === null) return { kept: false, reason: "not_yours" } as const;
  const machines = yield* runtimeMachines(device.organizationId);
  if (heldSealingKey(machines.map((machine) => machine.runtime.sealing)) !== input.sealing_public_key) {
    return { kept: false, reason: "other_key" } as const;
  }
  const trusted = yield* Effect.scoped(Effect.gen(function* () {
    const session = yield* (yield* OrganizationRuntime).open(device.organizationId);
    if (session.status !== "connected") return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
    return yield* session.connected.inspect().pipe(refused, clusterRead, outOfTime);
  }));
  if (!trusted.devices.includes(input.device)) return { kept: false, reason: "untrusted" } as const;
  const { drizzle } = yield* Database;
  const [kept] = yield* drizzle.insert(organizationRecoveryCopy).values({
    organizationId: device.organizationId, sealingPublicKey: input.sealing_public_key, holderKind: "device", holderCode: device.code,
    userId: caller.userId, sessionId: device.sessionId, copy: input.copy,
  }).onConflictDoUpdate({
    target: copyKey,
    set: { sessionId: device.sessionId, copy: input.copy, createdAt: sql`now()` },
    setWhere: eq(organizationRecoveryCopy.userId, caller.userId),
  }).returning({ code: organizationRecoveryCopy.holderCode });
  if (kept === undefined) return { kept: false, reason: "not_yours" } as const;
  yield* Effect.logInfo("A Device now holds a copy of the Organization's Sealing Key.").pipe(Effect.annotateLogs({
    organizationId: device.organizationId, device: device.code, sealingPublicKey: input.sealing_public_key, userId: caller.userId,
  }));
  return { kept: true, code: device.code } as const;
});

export const readDeviceCopy = Effect.fn("RecoveryCopy.readDevice")(function* (caller: Caller, input: typeof DeviceCopyQuery.Type) {
  const device = yield* bindSessionDevice(caller, input.device);
  if (device === null) return null;
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ copy: organizationRecoveryCopy.copy }).from(organizationRecoveryCopy).where(and(
    eq(organizationRecoveryCopy.organizationId, device.organizationId),
    eq(organizationRecoveryCopy.sealingPublicKey, input.sealing_public_key),
    eq(organizationRecoveryCopy.holderKind, "device"), eq(organizationRecoveryCopy.holderCode, device.code),
    eq(organizationRecoveryCopy.userId, caller.userId),
  )).limit(1);
  return row ?? null;
});
