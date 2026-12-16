import "@tanstack/react-start/server-only";
import type { KeyMember, MachineDetails, Passkey, SessionSigned, Signed, TrustedPasskey } from "@ployz/sdk";
import { type Against, deviceCode, installKey, passkeyCheckCode } from "@ployz/sdk/authority";
import {
  generateRegistrationOptions,
  type RegistrationResponseJSON,
  verifyRegistrationResponse,
} from "@simplewebauthn/server";
import { and, desc, eq, gt, inArray, isNotNull, sql } from "drizzle-orm";
import { Context, Data, Effect, Option, Schema } from "effect";
import type { Actor, Caller } from "#/modules/identity/actor";
import { session, user, verification } from "#/modules/identity/tables";
import { loadOrganizationConnections, SERVER_REACH_TIMEOUT_MS } from "#/modules/runtime/connections.server";
import { requireAccess, requireAccessById } from "#/modules/organization/access.server";
import { can, MemberRole } from "#/modules/organization/permissions";
import { member as organizationMember } from "#/modules/organization/tables";
import { passkeyKeyOf, type PasskeyKey } from "#/modules/passkeys/passkey-key";
import type { OnlyPasskey } from "#/modules/passkeys/passkey-statement";
import { passkeyCode } from "@ployz/sdk/authority";
import { organizationRecoveryCopy, passkey, passkeyTrustAsk, type RecoveryHolderKind } from "#/modules/passkeys/tables";
import { bindUserDevice } from "#/modules/key-removal/key-removal.server";
import { clusterRead, firstRuntimeRows } from "#/modules/runtime/organization-runtime.server";
import { Ployz } from "#/modules/runtime/ployz.server";
import { readOrganizationSealingKey } from "#/modules/sealing/sealing-key.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { checkedNow } from "#/db/tables";

/** Why a registration did not produce a passkey request. The browser shows the message as it is. */
export class PasskeyRefused extends Data.TaggedError("PasskeyRefused")<{ readonly message: string }> {
  readonly publicErrorCategory = "conflict" as const;
  readonly userFacing = true;
}

const CHALLENGE_TTL_MS = 5 * 60_000;
const challengeKey = (userId: string) => `passkey-registration:${userId}`;

/** The relying party a page at the Cloud URL registers for: its host, and its origin as the browser reports it. */
export const relyingPartyOf = (cloud: URL) => ({ id: cloud.hostname, origin: cloud.origin });

const person = Effect.fn("Passkeys.person")(function* (actor: Actor) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ email: user.email, name: user.name }).from(user).where(eq(user.id, actor.userId)).limit(1);
  if (row === undefined) return yield* new PasskeyRefused({ message: "Sign in again to add a passkey." });
  return row;
});

/** The Organization a member reads their passkeys' trust in. A support visit has no passkeys there. */
const member = Effect.fn("Passkeys.member")(function* (actor: Actor, organizationSlug: string) {
  const access = yield* requireAccess(actor, organizationSlug, "servers:read");
  if (access.kind !== "member") return yield* new PasskeyRefused({ message: "Only a member of the Organization has passkeys here." });
  return { organizationId: access.organization.id };
});

/** Whether this person has filed a passkey, which every Organization page waits on. */
export const hasPasskey = Effect.fn("Passkeys.has")(function* (userId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ code: passkey.code }).from(passkey).where(eq(passkey.userId, userId)).limit(1);
  return row !== undefined;
});

export const filedPasskey = (row: { credentialId: string; algorithm: PasskeyKey["algorithm"]; publicKey: string; account: string }, rp: Passkey["relying_party"]): Passkey => ({
  credential_id: row.credentialId,
  public_key: { algorithm: row.algorithm, key: row.publicKey },
  account: row.account,
  relying_party: rp,
});

export const ownPasskeyOfCredential = Effect.fn("Passkeys.ownOfCredential")(function* (userId: string, credentialId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({
    code: passkey.code, credentialId: passkey.credentialId, algorithm: passkey.algorithm, publicKey: passkey.publicKey, account: passkey.account,
  }).from(passkey).where(and(eq(passkey.userId, userId), eq(passkey.credentialId, credentialId))).limit(1);
  if (row === undefined) return null;
  const filed = filedPasskey(row, relyingPartyOf((yield* AppConfig).app.url));
  return { code: row.code, checkCode: passkeyCheckCode(filed.public_key), installLine: installKey(filed) };
});

/** The passkeys this person filed, newest first, as a browser asks for one and a Server's install line names it. */
export const ownPasskeys = Effect.fn("Passkeys.own")(function* (userId: string) {
  const { drizzle } = yield* Database;
  return yield* drizzle.select({
    code: passkey.code, credentialId: passkey.credentialId, algorithm: passkey.algorithm,
    publicKey: passkey.publicKey, account: passkey.account, createdAt: passkey.createdAt,
  }).from(passkey).where(eq(passkey.userId, userId)).orderBy(desc(passkey.createdAt));
});

const copiedPasskeyCodesOf = Effect.fn("Passkeys.copiedAny")(function* (organizationId: string, userId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ code: organizationRecoveryCopy.holderCode }).from(organizationRecoveryCopy).where(and(
    eq(organizationRecoveryCopy.organizationId, organizationId), eq(organizationRecoveryCopy.userId, userId),
    eq(organizationRecoveryCopy.holderKind, "passkey"),
  ));
  return new Set(rows.map(({ code }) => code));
});

export const copiedHolderCodes = Effect.fn("Passkeys.copied")(function* (
  organizationId: string, userId: string, sealingPublicKey: string, kind: RecoveryHolderKind,
) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ code: organizationRecoveryCopy.holderCode }).from(organizationRecoveryCopy).where(and(
    eq(organizationRecoveryCopy.organizationId, organizationId), eq(organizationRecoveryCopy.userId, userId),
    eq(organizationRecoveryCopy.sealingPublicKey, sealingPublicKey), eq(organizationRecoveryCopy.holderKind, kind),
  ));
  return new Set(rows.map(({ code }) => code));
});

/**
 * WebAuthn creation options for a new passkey that answers only to a verified user, kept on the device. The challenge
 * waits five minutes, one per user, so a second "Add passkey" replaces the first.
 */
export const beginPasskeyRegistration = Effect.fn("Passkeys.begin")(function* (actor: Actor) {
  const who = yield* person(actor);
  const rp = relyingPartyOf((yield* AppConfig).app.url);
  const options = yield* Effect.promise(() => generateRegistrationOptions({
    rpName: "Ployz",
    rpID: rp.id,
    userName: who.email,
    userDisplayName: who.name,
    attestationType: "none",
    authenticatorSelection: { residentKey: "required", userVerification: "required" },
    supportedAlgorithmIDs: [-8, -7],
    // SAFETY: WebAuthn Level 3 defines `prf` at registration; the installed DOM types predate it.
    extensions: { prf: {} } as AuthenticationExtensionsClientInputs,
  }));
  const { drizzle } = yield* Database;
  yield* drizzle.delete(verification).where(eq(verification.identifier, challengeKey(actor.userId)));
  yield* drizzle.insert(verification).values({
    identifier: challengeKey(actor.userId),
    value: options.challenge,
    expiresAt: sql`now() + make_interval(secs => ${CHALLENGE_TTL_MS / 1000})`,
  });
  return options;
});

/**
 * Checks the browser's answer against the waiting challenge, the Cloud origin and its relying party, with the user
 * verified, then files the passkey under the code its key hashes to. Filing proves nothing to a Server: only
 * `sudo ployz key add` there, with the passkey's key from an install command, makes the passkey trusted.
 */
export const finishPasskeyRegistration = Effect.fn("Passkeys.finish")(function* (actor: Actor, responseJson: string) {
  const who = yield* person(actor);
  const rp = relyingPartyOf((yield* AppConfig).app.url);
  const { drizzle } = yield* Database;
  const [challenge] = yield* drizzle.delete(verification)
    .where(and(eq(verification.identifier, challengeKey(actor.userId)), gt(verification.expiresAt, checkedNow())))
    .returning({ value: verification.value });
  if (challenge === undefined) return yield* new PasskeyRefused({ message: "That took too long. Add the passkey again." });
  // SAFETY: the verifier reads every field it needs from the parsed answer and throws on any it can't use.
  const verified = yield* Effect.tryPromise(() => verifyRegistrationResponse({
    response: JSON.parse(responseJson) as RegistrationResponseJSON,
    expectedChallenge: challenge.value,
    expectedOrigin: rp.origin,
    expectedRPID: rp.id,
    requireUserVerification: true,
    supportedAlgorithmIDs: [-8, -7],
  })).pipe(Effect.mapError(() => new PasskeyRefused({ message: "Your browser's answer didn't check out. Add the passkey again." })));
  if (!verified.verified) return yield* new PasskeyRefused({ message: "Your browser's answer didn't check out. Add the passkey again." });
  const credential = verified.registrationInfo.credential;
  const key = passkeyKeyOf(credential.publicKey);
  if (key === null) return yield* new PasskeyRefused({ message: "This passkey uses a kind of key Ployz servers can't check. Try another authenticator." });
  yield* drizzle.insert(passkey).values({
    userId: actor.userId,
    code: key.code,
    credentialId: credential.id,
    algorithm: key.algorithm,
    publicKey: key.key,
    account: who.email,
  }).onConflictDoNothing();
  return { code: key.code };
});

/**
 * Who approved a passkey, as one Server reports it, or null while that Server doesn't trust it. `server` means on that
 * Server's own terminal; `trusted` covers a call routed to it, and an approver a newer daemon names.
 */
export type PasskeyApproval =
  | { readonly by: "device"; readonly code: string }
  | { readonly by: "server" | "trusted" }
  | null;

/** What one Server says of a passkey; `unanswered` when Cloud couldn't read it. */
type ServerTrust = { readonly server: string; readonly approval: PasskeyApproval | "unanswered" };

/**
 * This person's passkeys, newest first, each with what every Server says about it. Cloud's
 * own rows never mark a passkey approved, so a passkey is trusted only on the Servers that list it.
 */
export const listPasskeys = Effect.fn("Passkeys.list")(function* (actor: Actor, organizationSlug: string) {
  const { organizationId } = yield* member(actor, organizationSlug);
  const rows = yield* ownPasskeys(actor.userId);
  const servers = rows.length === 0 ? [] : (yield* (yield* PasskeyTrust).trusted(organizationId)) ?? [];
  const answering = servers.flatMap(({ keys }) => keys === null ? [] : [keys.devices.map(deviceCode)]);
  const devices = (answering[0] ?? []).filter((device) => answering.every((held) => held.includes(device)));
  const rp = relyingPartyOf((yield* AppConfig).app.url);
  const sealingKey = (yield* readOrganizationSealingKey(organizationId))?.publicKey;
  const copied = sealingKey === undefined ? new Set<string>() : yield* copiedHolderCodes(organizationId, actor.userId, sealingKey, "passkey");
  const ownDevices = yield* signedInDevices(actor.userId);
  const asked = yield* askedCodes(organizationId, actor.userId);
  const devicesOf = ownDevices.length === 0 ? [] : servers;
  const copiedDevices = sealingKey === undefined || ownDevices.length === 0 ? new Set<string>()
    : yield* copiedHolderCodes(organizationId, actor.userId, sealingKey, "device");
  return {
    observed: servers.some((server) => server.passkeys !== null),
    approveFrom: yield* approvingDevice(actor.userId, devices),
    canAsk: rows.length > 0 && (yield* hasTrustedApprover(organizationId, servers)),
    passkeys: rows.map((row) => ({
      code: row.code,
      checkCode: passkeyCheckCode(filedPasskey(row, rp).public_key),
      installLine: installKey(filedPasskey(row, rp)),
      account: row.account,
      createdAt: row.createdAt.toISOString(),
      recovery: copied.has(row.code),
      asked: asked.has(row.code),
      servers: servers.map(({ server, passkeys }): ServerTrust =>
        ({ server, approval: passkeys === null ? "unanswered" : approvalOf(passkeys, row.code) })),
    })),
    devices: ownDevices.map((device) => ({
      ...device,
      recovery: copiedDevices.has(device.shortCode),
      servers: devicesOf.map(({ server, keys }): DeviceTrust =>
        ({ server, trusted: keys === null ? "unanswered" : keys.devices.some((key) => deviceCode(key) === device.shortCode) })),
    })),
  };
});

const askedCodes = Effect.fn("Passkeys.asked")(function* (organizationId: string, userId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ code: passkeyTrustAsk.passkeyCode }).from(passkeyTrustAsk)
    .where(and(eq(passkeyTrustAsk.organizationId, organizationId), eq(passkeyTrustAsk.userId, userId)));
  return new Set(rows.map(({ code }) => code));
});

const APPROVER_ROLES = MemberRole.literals.filter((role) => can(role, "servers:shell"));

export function trustedOnEveryAnswering(servers: readonly ServerPasskeys[]): Set<string> {
  const answered = servers.flatMap(({ passkeys }) => passkeys === null ? [] : [new Set(passkeys.map(({ code }) => code))]);
  const [first, ...rest] = answered;
  if (first === undefined) return new Set();
  return new Set([...first].filter((code) => rest.every((held) => held.has(code))));
}

const hasTrustedApprover = Effect.fn("Passkeys.hasTrustedApprover")(function* (
  organizationId: string,
  servers: readonly ServerPasskeys[],
) {
  const trusted = [...trustedOnEveryAnswering(servers)];
  if (trusted.length === 0) return false;
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ code: passkey.code }).from(passkey)
    .innerJoin(
      organizationMember,
      and(eq(organizationMember.userId, passkey.userId), eq(organizationMember.organizationId, organizationId)),
    )
    .where(and(inArray(organizationMember.role, [...APPROVER_ROLES]), inArray(passkey.code, trusted)))
    .limit(1);
  return row !== undefined;
});

export const askTrust = Effect.fn("Passkeys.askTrust")(function* (actor: Actor, organizationSlug: string, code: string) {
  const { organizationId } = yield* member(actor, organizationSlug);
  const { drizzle } = yield* Database;
  const [own] = yield* drizzle.select({ code: passkey.code }).from(passkey).where(and(eq(passkey.userId, actor.userId), eq(passkey.code, code))).limit(1);
  if (own === undefined) return yield* new PasskeyRefused({ message: "That passkey isn't yours." });
  const servers = (yield* (yield* PasskeyTrust).trusted(organizationId)) ?? [];
  if (!(yield* hasTrustedApprover(organizationId, servers))) {
    return yield* new PasskeyRefused({
      message: "No owner or admin has a passkey your servers trust yet. Approve it from a trusted device or on each server.",
    });
  }
  yield* drizzle.insert(passkeyTrustAsk).values({ organizationId, userId: actor.userId, passkeyCode: code }).onConflictDoNothing();
});

export const trustAsks = Effect.fn("Passkeys.trustAsks")(function* (actor: Actor, organizationSlug: string) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "servers:shell");
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({
    userId: passkeyTrustAsk.userId, askedAt: passkeyTrustAsk.createdAt, name: user.name,
    code: passkey.code, credentialId: passkey.credentialId, algorithm: passkey.algorithm, publicKey: passkey.publicKey, account: passkey.account,
  }).from(passkeyTrustAsk)
    .innerJoin(passkey, and(eq(passkey.userId, passkeyTrustAsk.userId), eq(passkey.code, passkeyTrustAsk.passkeyCode)))
    .innerJoin(user, eq(user.id, passkeyTrustAsk.userId))
    .where(eq(passkeyTrustAsk.organizationId, organization.id))
    .orderBy(passkeyTrustAsk.createdAt);
  const servers = rows.length === 0 ? [] : (yield* (yield* PasskeyTrust).trusted(organization.id)) ?? [];
  const fleet = rows.length === 0 ? 0 : (yield* firstRuntimeRows(organization.id).pipe(Effect.orElseSucceed(() => null)))?.machines.length ?? 0;
  const viewer = rows.length === 0 ? [] : yield* ownPasskeys(actor.userId);
  const everywhere = trustedOnEveryAnswering(servers);
  const approvers: OnlyPasskey[] = viewer
    .filter((row) => everywhere.has(row.code))
    .map(({ credentialId, code }) => ({ credentialId, code }));
  const rp = relyingPartyOf((yield* AppConfig).app.url);
  const cluster = (yield* readOrganizationSealingKey(organization.id))?.publicKey ?? null;
  const asks = rows.map((row) => {
    const filed = filedPasskey(row, rp);
    return {
      userId: row.userId,
      name: row.name,
      code: row.code,
      checkCode: passkeyCheckCode(filed.public_key),
      passkey: filed,
      askedAt: row.askedAt.toISOString(),
      servers: servers.map(({ server, passkeys }): ServerTrust =>
        ({ server, approval: passkeys === null ? "unanswered" : approvalOf(passkeys, row.code) })),
    };
  });
  const pending = fleet === 0 ? asks : asks.filter(({ servers: answers }) => answers.length < fleet || answers.some(({ approval }) => approval === null || approval === "unanswered"));
  const visible = approvers.length === 0 ? pending.filter((ask) => ask.userId !== actor.userId) : pending;
  return {
    asks: visible,
    terms: cluster === null ? null : { cluster, members: servers.flatMap(({ member }) => member ?? []) },
    approvers,
  };
});

const TrustedInStep = Schema.Struct({
  body: Schema.fromJsonString(Schema.Struct({
    change: Schema.Struct({
      kind: Schema.Literal("trust"),
      key: Schema.Struct({ kind: Schema.Literal("passkey"), passkey: Schema.Struct({ public_key: Schema.Struct({ algorithm: Schema.String, key: Schema.String }) }) }),
    }),
  })),
});

const NOT_THIS_PASSKEY = "That approval names another passkey. Try again.";

export const trustMemberPasskey = Effect.fn("Passkeys.trustMember")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly userId: string; readonly code: string; readonly step: Signed },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:shell");
  const { drizzle } = yield* Database;
  const [asked] = yield* drizzle.select({ algorithm: passkey.algorithm, publicKey: passkey.publicKey }).from(passkeyTrustAsk)
    .innerJoin(passkey, and(eq(passkey.userId, passkeyTrustAsk.userId), eq(passkey.code, passkeyTrustAsk.passkeyCode)))
    .where(and(eq(passkeyTrustAsk.organizationId, organization.id), eq(passkeyTrustAsk.userId, input.userId), eq(passkeyTrustAsk.passkeyCode, input.code)))
    .limit(1);
  if (asked === undefined) return yield* new PasskeyRefused({ message: "Nobody is waiting for that passkey to be trusted." });
  const named = Option.getOrUndefined(Schema.decodeUnknownOption(TrustedInStep)(input.step))?.body.change.key.passkey.public_key;
  if (named?.algorithm !== asked.algorithm || named.key !== asked.publicKey) return yield* new PasskeyRefused({ message: NOT_THIS_PASSKEY });
  const loaded = yield* loadOrganizationConnections(organization.id);
  if (loaded.kind !== "ready" || loaded.connections.length === 0) return yield* new PasskeyRefused({ message: "Couldn't reach your servers. Try again." });
  const ployz = yield* Ployz;
  const frame = yield* firstRuntimeRows(organization.id).pipe(Effect.orElseSucceed(() => null));
  const names = new Map<string, string>(frame?.machines.map(({ machine }) => [machine.id, machine.name]) ?? []);
  const expect = loaded.sealingPublicKey === null ? null : { sealingPublicKey: loaded.sealingPublicKey, allowUnverified: true };
  const answers = yield* Effect.scoped(Effect.gen(function* () {
    const session = yield* ployz.connect({ connections: loaded.connections, timeoutMs: SERVER_REACH_TIMEOUT_MS, expect });
    return yield* session.trustKey(input.step);
  })).pipe(Effect.mapError(() => new PasskeyRefused({ message: "Couldn't reach your servers. Try again." })));
  if (answers.length === 0) return yield* new PasskeyRefused({ message: "Couldn't reach your servers. Try again." });
  const server = (machine: string) => names.get(machine) ?? machine;
  const trusted = answers.flatMap((answer) => answer.answer === "set" ? [server(answer.machine)] : []);
  const refused = answers.flatMap((answer) => answer.answer === "refused" ? [{ server: server(answer.machine), reason: answer.reason }] : []);
  const after = refused.length === 0 && names.size > 0 ? (yield* (yield* PasskeyTrust).trusted(organization.id)) ?? [] : [];
  const waiting = [...names].flatMap(([id, name]) => {
    const read = after.find((answer) => answer.id === id);
    return read?.passkeys != null && approvalOf(read.passkeys, input.code) !== null ? [] : [name];
  });
  const everywhere = refused.length === 0 && names.size > 0 && waiting.length === 0;
  if (everywhere) {
    yield* drizzle.delete(passkeyTrustAsk).where(and(
      eq(passkeyTrustAsk.organizationId, organization.id), eq(passkeyTrustAsk.userId, input.userId), eq(passkeyTrustAsk.passkeyCode, input.code),
    ));
  }
  return { trusted, refused, done: everywhere, waiting };
});

export const endBrowserSession = Effect.fn("Passkeys.endBrowserSession")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly end: Signed },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const loaded = yield* loadOrganizationConnections(organization.id);
  if (loaded.kind !== "ready" || loaded.connections.length === 0) return { everywhere: false };
  const ployz = yield* Ployz;
  const expect = loaded.sealingPublicKey === null ? null : { sealingPublicKey: loaded.sealingPublicKey, allowUnverified: true };
  const answers = yield* Effect.scoped(Effect.gen(function* () {
    const session = yield* ployz.connect({ connections: loaded.connections, timeoutMs: SERVER_REACH_TIMEOUT_MS, expect });
    return yield* session.endSession(input.end);
  })).pipe(
    Effect.tapError((error) => Effect.logWarning("Couldn't hand a browser session's End to the Servers.", { organizationId: organization.id, error })),
    Effect.orElseSucceed(() => null),
  );
  return { everywhere: answers !== null && answers.length > 0 && answers.every((answer) => answer.answer === "ended") };
});

export const witnessBrowserSession = Effect.fn("Passkeys.witnessBrowserSession")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly signed: SessionSigned },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const loaded = yield* loadOrganizationConnections(organization.id);
  if (loaded.kind !== "ready" || loaded.connections.length === 0) return { witnessed: false } as const;
  const ployz = yield* Ployz;
  const expect = loaded.sealingPublicKey === null ? null : { sealingPublicKey: loaded.sealingPublicKey, allowUnverified: true };
  return yield* Effect.scoped(Effect.gen(function* () {
    const session = yield* ployz.connect({ connections: loaded.connections, timeoutMs: SERVER_REACH_TIMEOUT_MS, expect });
    return { witnessed: true, receipt: (yield* session.witnessSession(input.signed)).receipt } as const;
  })).pipe(
    Effect.tapError((error) => Effect.logWarning("A Server didn't witness a browser session's statement.", { organizationId: organization.id, error })),
    Effect.orElseSucceed(() => ({ witnessed: false }) as const),
  );
});

type DeviceTrust = { readonly server: string; readonly trusted: boolean | "unanswered" };

const signedInDevices = Effect.fn("Passkeys.signedInDevices")(function* (userId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ shortCode: session.deviceCode, userAgent: session.userAgent, lastActiveAt: session.updatedAt }).from(session)
    .where(and(eq(session.userId, userId), isNotNull(session.deviceCode), gt(session.expiresAt, checkedNow())))
    .orderBy(desc(session.updatedAt));
  const newest = new Map<string, { shortCode: string; userAgent: string | null; lastActiveAt: string }>();
  for (const { shortCode, userAgent, lastActiveAt } of rows) {
    if (shortCode === null || newest.has(shortCode)) continue;
    newest.set(shortCode, { shortCode, userAgent, lastActiveAt: lastActiveAt.toISOString() });
  }
  return [...newest.values()];
});

export const approvingDevice = Effect.fn("Passkeys.approvingDevice")(function* (userId: string, trusted: readonly string[]) {
  if (trusted.length === 0) return null;
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ device: session.deviceCode, lastActiveAt: session.updatedAt }).from(session)
    .where(and(eq(session.userId, userId), inArray(session.deviceCode, [...trusted])))
    .orderBy(desc(session.updatedAt)).limit(1);
  return row?.device == null ? null : { device: row.device, lastActiveAt: row.lastActiveAt.toISOString() };
});

export const approvalOf = (passkeys: readonly { code: string; trusted: TrustedPasskey }[], code: string): PasskeyApproval => {
  const held = passkeys.find((passkey) => passkey.code === code);
  if (held === undefined) return null;
  const by = held.trusted.approved_by;
  if (by.by === "device") return { by: "device", code: by.code };
  return { by: by.by === "server" ? "server" : "trusted" };
};

export type ServerPasskeys = {
  readonly id: string | null; readonly server: string;
  readonly passkeys: readonly { code: string; trusted: TrustedPasskey }[] | null; readonly keys: Against["trusted"] | null;
  readonly member?: KeyMember | null;
};

/**
 * Each Server's own list of trusted passkeys, read from it directly through one entry. A Server that doesn't answer reads
 * `null`; with no entry at all, there is no Server to list. `null` when Cloud reached none of them.
 */
export const trustedPasskeys = Effect.fn("Passkeys.trusted")(function* (organizationId: string) {
  const loaded = yield* loadOrganizationConnections(organizationId);
  if (loaded.kind !== "ready" || loaded.connections.length === 0) return [];
  const ployz = yield* Ployz;
  const frame = yield* firstRuntimeRows(organizationId).pipe(Effect.orElseSucceed(() => null));
  const expect = loaded.sealingPublicKey === null ? null : { sealingPublicKey: loaded.sealingPublicKey, allowUnverified: true };
  const listed = (details: MachineDetails) => ({
    passkeys: (details.passkeys ?? []).map((trusted) => ({ code: passkeyCode(trusted.passkey.public_key), trusted })),
    keys: { devices: details.devices, passkeys: details.passkeys, grants: details.grants },
    member: { id: details.id, public_key: details.public_key },
  });
  return yield* Effect.scoped(Effect.gen(function* () {
    const session = yield* ployz.connect({ connections: loaded.connections, timeoutMs: SERVER_REACH_TIMEOUT_MS, expect }, { closeWithin: clusterRead });
    const machines = frame?.machines.map(({ machine }) => ({ id: machine.id, name: machine.name })) ?? [];
    if (machines.length === 0) {
      const details = yield* session.inspect();
      return [{ id: details.machine?.id ?? null, server: details.machine?.name ?? details.id, ...listed(details) }] satisfies ServerPasskeys[];
    }
    return yield* Effect.forEach(machines, ({ id, name }) => session.inspectMachine(id).pipe(
      Effect.timeout(SERVER_REACH_TIMEOUT_MS),
      Effect.map((details): ServerPasskeys => ({ id, server: name, ...listed(details) })),
      Effect.orElseSucceed((): ServerPasskeys => ({ id, server: name, passkeys: null, keys: null, member: null })),
    ), { concurrency: "unbounded" });
  })).pipe(clusterRead, Effect.orElseSucceed((): ServerPasskeys[] | null => null));
});

/**
 * The key a new Server's install line carries, which it trusts to found or join the Cluster: your passkey, when every
 * Server Cloud reads trusts it, or before there is a Cluster your newest one holding a copy of the Sealing Key, else your newest. Otherwise the line carries none, and
 * names whose passkeys the Servers trust, with the key of yours they could be told to trust.
 */
export type InstallKey =
  | { readonly kind: "key"; readonly key: string; readonly account: string }
  | { readonly kind: "no_passkey" }
  | { readonly kind: "unreachable" }
  | { readonly kind: "untrusted"; readonly trustedBy: readonly string[]; readonly yours: string | null };

export const readInstallKey = Effect.fn("Passkeys.installKey")(function* (actor: Actor, organizationSlug: string) {
  const { organizationId } = yield* member(actor, organizationSlug);
  const rows = yield* ownPasskeys(actor.userId);
  const rp = relyingPartyOf((yield* AppConfig).app.url);
  const filed = (row: (typeof rows)[number]) => filedPasskey(row, rp);
  const servers = yield* (yield* PasskeyTrust).trusted(organizationId);
  if (servers === null) return { kind: "unreachable" } satisfies InstallKey;
  const copied = yield* copiedPasskeyCodesOf(organizationId, actor.userId);
  const newest = rows.find(({ code }) => copied.has(code)) ?? rows[0];
  if (servers.length === 0) {
    return newest === undefined
      ? { kind: "no_passkey" } satisfies InstallKey
      : { kind: "key", key: installKey(filed(newest)), account: newest.account } satisfies InstallKey;
  }
  const answered = servers.flatMap(({ passkeys }) => passkeys === null ? [] : [passkeys]);
  // A Server that didn't answer might trust none of them, and a line it can't verify would leave its joiner stuck.
  if (answered.length < servers.length) return { kind: "unreachable" } satisfies InstallKey;
  // Trusted on every Server, as the first one holds it.
  const everywhere = (answered[0] ?? []).filter(({ code }) => answered.every((held) => held.some((passkey) => passkey.code === code)));
  const yours = rows.flatMap((row) => everywhere.find(({ code }) => code === row.code) ?? [])[0];
  if (yours !== undefined) {
    return { kind: "key", key: installKey(yours.trusted.passkey), account: yours.trusted.passkey.account } satisfies InstallKey;
  }
  return {
    kind: "untrusted",
    trustedBy: [...new Set(everywhere.map(({ trusted }) => trusted.passkey.account))],
    yours: newest === undefined ? null : installKey(filed(newest)),
  } satisfies InstallKey;
});

export const entryTrust = Effect.fn("Passkeys.entryTrust")(function* (organizationId: string) {
  const loaded = yield* loadOrganizationConnections(organizationId);
  if (loaded.kind !== "ready" || loaded.connections.length === 0) return null;
  const ployz = yield* Ployz;
  const expect = loaded.sealingPublicKey === null ? null : { sealingPublicKey: loaded.sealingPublicKey, allowUnverified: true };
  return yield* Effect.scoped(Effect.gen(function* () {
    const session = yield* ployz.connect({ connections: loaded.connections, timeoutMs: SERVER_REACH_TIMEOUT_MS, expect }, { closeWithin: clusterRead });
    const details = yield* session.inspect();
    return {
      passkeys: (details.passkeys ?? []).map((trusted) => passkeyCode(trusted.passkey.public_key)),
      devices: details.devices.map(deviceCode),
      deviceKeys: details.devices,
    };
  })).pipe(clusterRead, Effect.orElseSucceed(() => null));
});

export const PasskeyTrust = Context.Reference<{ readonly entry: typeof entryTrust; readonly trusted: typeof trustedPasskeys }>("ployz/PasskeyTrust", {
  defaultValue: () => ({ entry: entryTrust, trusted: trustedPasskeys }),
});

export const CliPasskeysInput = Schema.Struct({
  organizationId: Schema.String,
  device: Schema.optional(Schema.String.check(Schema.isPattern(/^[a-z2-7]{10}$/))),
});

const rememberCallerDevice = Effect.fn("Passkeys.rememberCallerDevice")(function* (caller: Caller, device: string) {
  if (caller.credential.kind !== "session") return;
  const { drizzle } = yield* Database;
  yield* drizzle.update(session).set({ deviceCode: device, updatedAt: sql`now()` }).where(eq(session.id, caller.credential.id));
  yield* bindUserDevice(caller.userId, device);
});

export const cliPasskeys = Effect.fn("Passkeys.cli")(function* (caller: Caller, input: typeof CliPasskeysInput.Type) {
  const { organization } = yield* requireAccessById(caller, input.organizationId, "servers:read");
  if (input.device !== undefined) yield* rememberCallerDevice(caller, input.device);
  const rows = yield* ownPasskeys(caller.userId);
  const rp = relyingPartyOf((yield* AppConfig).app.url);
  const entry = yield* entryTrust(organization.id);
  return {
    passkeys: rows.map((row) => ({
      line: installKey(filedPasskey(row, rp)),
      account: row.account,
      createdAt: row.createdAt.toISOString(),
      entryTrusts: entry === null ? null : entry.passkeys.includes(row.code),
    })),
    entryTrustsDevice: entry === null || input.device === undefined ? null : entry.devices.includes(input.device),
  };
});
