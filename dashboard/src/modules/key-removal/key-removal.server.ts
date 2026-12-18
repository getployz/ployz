import "@tanstack/react-start/server-only";
import type { Connection, KeyRef, Signed } from "@ployz/sdk";
import { deviceCode } from "@ployz/sdk/authority";
import { and, eq, isNotNull, sql } from "drizzle-orm";
import { Data, Effect, Schema } from "effect";
import type { Actor, Caller } from "#/modules/identity/actor";
import { session, user } from "#/modules/identity/tables";
import { memberKeyRemoval, memberKeyRemovalServer, userDevice } from "#/modules/key-removal/tables";
import { requireAccess, requireAccessById } from "#/modules/organization/access.server";
import { passkey } from "#/modules/passkeys/tables";
import { clusterRead } from "#/modules/runtime/organization-runtime.server";
import { loadOrganizationConnections, SERVER_REACH_TIMEOUT_MS } from "#/modules/runtime/connections.server";
import { Ployz } from "#/modules/runtime/ployz.server";
import { SignedStep } from "#/lib/signed-schema";
import { Database } from "#/server/database.server";

export class KeyRemovalRefused extends Data.TaggedError("KeyRemovalRefused")<{ readonly message: string }> {
  readonly publicErrorCategory = "conflict" as const;
  readonly userFacing = true;
}

/** Notes the keys `userId` holds, as Cloud knows them, for removal from the Organization's Servers. Runs in the transaction that ends the membership. */
export const recordKeyRemoval = Effect.fn("KeyRemoval.record")(function* (organizationId: string, userId: string) {
  const { drizzle } = yield* Database;
  const [person] = yield* drizzle.select({ name: user.name, email: user.email }).from(user).where(eq(user.id, userId));
  if (person === undefined) return;
  const passkeys = (yield* drizzle.select({ algorithm: passkey.algorithm, key: passkey.publicKey }).from(passkey).where(eq(passkey.userId, userId)))
    .map(({ algorithm, key }) => ({ algorithm, key }));
  const devices = [...new Set([
    ...(yield* drizzle.select({ code: session.deviceCode }).from(session).where(and(eq(session.userId, userId), isNotNull(session.deviceCode)))),
    ...(yield* drizzle.select({ code: userDevice.code }).from(userDevice).where(eq(userDevice.userId, userId))),
  ].flatMap(({ code }) => code === null ? [] : [code]))];
  if (passkeys.length === 0 && devices.length === 0) return;
  yield* drizzle.delete(memberKeyRemoval).where(and(eq(memberKeyRemoval.organizationId, organizationId), eq(memberKeyRemoval.userId, userId)));
  yield* drizzle.insert(memberKeyRemoval).values({ organizationId, userId, name: person.name, email: person.email, passkeys, devices });
});

export const bindUserDevice = Effect.fn("KeyRemoval.bindDevice")(function* (userId: string, code: string) {
  const { drizzle } = yield* Database;
  yield* drizzle.insert(userDevice).values({ userId, code }).onConflictDoNothing();
});

type Removal = typeof memberKeyRemoval.$inferSelect;

const serversOf = (connections: readonly Connection[]) =>
  connections.flatMap(({ machine_id, name }) => machine_id === undefined ? [] : [{ id: machine_id, name: name ?? machine_id }]);

const ofRemoval = (removal: Pick<Removal, "organizationId" | "userId">) =>
  and(eq(memberKeyRemoval.organizationId, removal.organizationId), eq(memberKeyRemoval.userId, removal.userId));

const answersOf = (removal: Pick<Removal, "organizationId" | "userId" | "signing">) => and(
  eq(memberKeyRemovalServer.organizationId, removal.organizationId),
  eq(memberKeyRemovalServer.userId, removal.userId),
  eq(memberKeyRemovalServer.signing, removal.signing),
);

const RemovalBody = Schema.fromJsonString(Schema.Struct({
  cluster: Schema.String,
  change: Schema.Struct({
    kind: Schema.Literal("remove"),
    key: Schema.Union([
      Schema.Struct({ kind: Schema.Literal("device"), key: Schema.String }),
      Schema.Struct({ kind: Schema.Literal("passkey"), key: Schema.Struct({ algorithm: Schema.String, key: Schema.String }) }),
    ]),
  }),
}));

const removedBy = (steps: readonly Signed[]) => steps.flatMap((step) => {
  const body = Schema.decodeUnknownOption(RemovalBody)(step.body);
  return body._tag === "None" ? [] : [body.value];
});

const unresolvedOf = (removal: Removal) => {
  const covered = new Set(removedBy(removal.steps ?? []).flatMap(({ change: { key } }) => key.kind === "device" ? [deviceCode(key.key)] : []));
  return removal.devices.filter((code) => !covered.has(code));
};

const keysOf = (removal: Removal, listed: ReadonlyMap<string, string>, refused: boolean): KeyRef[] => {
  const removed = removedBy(refused ? [] : removal.steps ?? []).map(({ change: { key } }) => key);
  const passkeys = removal.passkeys.filter(({ key }) => !removed.some((done) => done.kind === "passkey" && done.key.key === key));
  const devices = refused || removal.steps === null ? removal.devices : unresolvedOf(removal);
  return [
    ...passkeys.map((key): KeyRef => ({ kind: "passkey", key })),
    ...devices.flatMap((code): KeyRef[] => {
      const key = listed.get(code);
      return key === undefined ? [] : [{ kind: "device", key }];
    }),
  ];
};

const listedDevices = Effect.fn("KeyRemoval.listedDevices")(function* (organizationId: string) {
  const loaded = yield* loadOrganizationConnections(organizationId);
  const listed = new Map<string, string>();
  if (loaded.kind !== "ready" || loaded.connections.length === 0) return { listed, everyServer: true };
  const ployz = yield* Ployz;
  const expect = loaded.sealingPublicKey === null ? null : { sealingPublicKey: loaded.sealingPublicKey, allowUnverified: true };
  let answered = 0;
  yield* Effect.scoped(Effect.gen(function* () {
    const reached = yield* ployz.connect({ connections: loaded.connections, timeoutMs: SERVER_REACH_TIMEOUT_MS, expect }, { closeWithin: clusterRead });
    yield* Effect.forEach(serversOf(loaded.connections), ({ id }) => reached.inspectMachine(id).pipe(
      Effect.timeout(SERVER_REACH_TIMEOUT_MS),
      Effect.tap((details) => Effect.sync(() => {
        answered += 1;
        const removed = (details.removed_keys ?? []).flatMap((key) => key.kind === "device" ? [key.key] : []);
        for (const key of [...details.devices, ...removed]) listed.set(deviceCode(key), key);
      })),
      Effect.ignore,
    ), { concurrency: "unbounded", discard: true });
  })).pipe(clusterRead, Effect.ignore);
  return { listed, everyServer: answered === serversOf(loaded.connections).length };
});

export const keyRemovals = Effect.fn("KeyRemoval.list")(function* (organizationId: string, { discover = true }: { readonly discover?: boolean } = {}) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select().from(memberKeyRemoval).where(eq(memberKeyRemoval.organizationId, organizationId)).orderBy(memberKeyRemoval.createdAt);
  if (rows.length === 0) return { cluster: null, removals: [] };
  const loaded = yield* loadOrganizationConnections(organizationId);
  const servers = loaded.kind === "ready" ? serversOf(loaded.connections) : [];
  if (servers.length === 0) {
    yield* drizzle.delete(memberKeyRemoval).where(eq(memberKeyRemoval.organizationId, organizationId));
    return { cluster: null, removals: [] };
  }
  const answers = (yield* drizzle.select().from(memberKeyRemovalServer).where(eq(memberKeyRemovalServer.organizationId, organizationId)))
    .filter((answer) => rows.some((row) => row.userId === answer.userId && row.signing === answer.signing));
  const refused = (row: Removal) => answers.some((answer) => answer.userId === row.userId && answer.refusal !== null);
  const signable = (row: Removal) => row.steps === null || unresolvedOf(row).length > 0 || refused(row);
  const { listed, everyServer } = discover && rows.some(signable) ? yield* listedDevices(organizationId) : { listed: new Map<string, string>(), everyServer: false };
  const removals: Array<{ userId: string; name: string; email: string; signed: boolean; needsSignature: boolean; keys: KeyRef[]; waiting: string[]; refused: Array<{ server: string; reason: string }> }> = [];
  for (const row of rows) {
    const keys = discover && signable(row) ? keysOf(row, listed, refused(row)) : [];
    if (discover && row.steps === null && keys.length === 0 && everyServer) {
      yield* drizzle.delete(memberKeyRemoval).where(ofRemoval(row));
      continue;
    }
    const answered = answers.filter((answer) => answer.userId === row.userId);
    removals.push({
      userId: row.userId,
      name: row.name,
      email: row.email,
      signed: row.steps !== null,
      needsSignature: signable(row),
      keys,
      waiting: servers.filter(({ id }) => !answered.some((answer) => answer.machineId === id && answer.removedAt !== null)).map(({ name }) => name),
      refused: answered.flatMap((answer) => answer.refusal === null ? [] : [{
        server: servers.find(({ id }) => id === answer.machineId)?.name ?? answer.machineId,
        reason: answer.refusal,
      }]),
    });
  }
  return { cluster: loaded.kind === "ready" ? loaded.sealingPublicKey : null, removals };
});

const removesOnlyKeysOf = (removal: Removal, cluster: string, steps: readonly Signed[]) => steps.every((step) => {
  const [body] = removedBy([step]);
  if (body === undefined || body.cluster !== cluster) return false;
  const key = body.change.key;
  return key.kind === "device"
    ? removal.devices.includes(deviceCode(key.key))
    : removal.passkeys.some((held) => held.algorithm === key.key.algorithm && held.key === key.key.key);
});

/** Hands every signed removal to each Server that hasn't removed its keys, and forgets a removal once every Server has. */
export const deliverKeyRemovals = Effect.fn("KeyRemoval.deliver")(function* (organizationId?: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select().from(memberKeyRemoval)
    .where(and(isNotNull(memberKeyRemoval.steps), organizationId === undefined ? undefined : eq(memberKeyRemoval.organizationId, organizationId)));
  const ployz = yield* Ployz;
  yield* Effect.forEach(rows, (row) => Effect.gen(function* () {
    const loaded = yield* loadOrganizationConnections(row.organizationId);
    const servers = loaded.kind === "ready" ? serversOf(loaded.connections) : [];
    const done = new Set((yield* drizzle.select({ machineId: memberKeyRemovalServer.machineId }).from(memberKeyRemovalServer)
      .where(and(answersOf(row), isNotNull(memberKeyRemovalServer.removedAt)))).map(({ machineId }) => machineId));
    const left = servers.filter(({ id }) => !done.has(id));
    if (left.length > 0 && loaded.kind === "ready") {
      const expect = loaded.sealingPublicKey === null ? null : { sealingPublicKey: loaded.sealingPublicKey, allowUnverified: true };
      yield* Effect.scoped(Effect.gen(function* () {
        const reached = yield* ployz.connect({ connections: loaded.connections, timeoutMs: SERVER_REACH_TIMEOUT_MS, expect });
        yield* Effect.forEach(left, ({ id }) => Effect.gen(function* () {
          let refusal: string | null = null;
          for (const step of row.steps ?? []) {
            const answer = yield* reached.removeKey(step, id);
            if (answer.answer === "set") continue;
            if (answer.code === "unavailable") return;
            refusal = answer.reason;
            break;
          }
          const answered = refusal === null ? { removedAt: sql`now()`, refusal: null } : { removedAt: null, refusal };
          yield* drizzle.insert(memberKeyRemovalServer)
            .values({ organizationId: row.organizationId, userId: row.userId, machineId: id, signing: row.signing, ...answered })
            .onConflictDoUpdate({
              target: [memberKeyRemovalServer.organizationId, memberKeyRemovalServer.userId, memberKeyRemovalServer.machineId, memberKeyRemovalServer.signing],
              set: { ...answered, updatedAt: sql`now()` },
            });
        }).pipe(Effect.timeout(SERVER_REACH_TIMEOUT_MS), Effect.ignore), { concurrency: 4, discard: true });
      })).pipe(Effect.tapError((error) => Effect.logWarning("Couldn't reach the Servers to remove a former member's keys.", { organizationId: row.organizationId, error })), Effect.ignore);
    }
    if (loaded.kind !== "ready") return;
    const removedOn = new Set((yield* drizzle.select({ machineId: memberKeyRemovalServer.machineId }).from(memberKeyRemovalServer)
      .where(and(answersOf(row), isNotNull(memberKeyRemovalServer.removedAt)))).map(({ machineId }) => machineId));
    if (!servers.every(({ id }) => removedOn.has(id))) return;
    const unresolved = unresolvedOf(row);
    if (unresolved.length > 0) {
      const { listed, everyServer } = yield* listedDevices(row.organizationId);
      if (!everyServer || unresolved.some((code) => listed.has(code))) return;
    }
    yield* drizzle.delete(memberKeyRemoval).where(and(ofRemoval(row), eq(memberKeyRemoval.signing, row.signing)));
  }), { discard: true });
});

export const signKeyRemoval = Effect.fn("KeyRemoval.sign")(function* (
  organizationId: string,
  signedBy: string,
  input: { readonly userId: string; readonly steps: readonly Signed[] },
) {
  const { drizzle } = yield* Database;
  const [removal] = yield* drizzle.select().from(memberKeyRemoval).where(ofRemoval({ organizationId, userId: input.userId }));
  if (removal === undefined) return yield* new KeyRemovalRefused({ message: "Their keys are already removed." });
  const loaded = yield* loadOrganizationConnections(organizationId);
  const cluster = loaded.kind === "ready" ? loaded.sealingPublicKey : null;
  if (cluster === null || input.steps.length === 0 || !removesOnlyKeysOf(removal, cluster, input.steps)) {
    return yield* new KeyRemovalRefused({ message: "That removal names other keys. Try again." });
  }
  const refused = yield* drizzle.select({ machineId: memberKeyRemovalServer.machineId }).from(memberKeyRemovalServer)
    .where(and(answersOf(removal), isNotNull(memberKeyRemovalServer.refusal))).limit(1);
  const kept = refused.length > 0 ? [] : (removal.steps ?? []).filter((step) => !input.steps.some(({ body }) => body === step.body));
  const steps = [...kept, ...input.steps];
  const passkeys = removedBy(steps).flatMap(({ change: { key } }) => key.kind === "passkey" ? [key.key.key] : []);
  if (!removal.passkeys.every(({ key }) => passkeys.includes(key))) {
    return yield* new KeyRemovalRefused({ message: "That removal leaves some of their keys. Try again." });
  }
  const saved = yield* drizzle.update(memberKeyRemoval).set({ steps, signedBy, signedAt: sql`now()`, signing: removal.signing + 1 })
    .where(and(ofRemoval(removal), eq(memberKeyRemoval.signing, removal.signing))).returning({ userId: memberKeyRemoval.userId });
  if (saved.length === 0) return yield* new KeyRemovalRefused({ message: "Someone else just signed this. Try again." });
  yield* deliverKeyRemovals(organizationId);
});

export const keyRemovalsFor = Effect.fn("KeyRemoval.listFor")(function* (actor: Actor, organizationSlug: string) {
  const { organization } = yield* requireAccess(actor, organizationSlug, "servers:shell");
  return yield* keyRemovals(organization.id);
});

export const signKeyRemovalFor = Effect.fn("KeyRemoval.signFor")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly userId: string; readonly steps: readonly Signed[] },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:shell");
  yield* signKeyRemoval(organization.id, actor.userId, input);
  return yield* keyRemovals(organization.id);
});

export const CliKeyRemovalsInput = Schema.Struct({
  organizationId: Schema.String,
  keys: Schema.optional(Schema.Boolean),
  sign: Schema.optional(Schema.Struct({ userId: Schema.String, steps: Schema.Array(SignedStep).check(Schema.isMaxLength(64)) })),
});

export const cliKeyRemovals = Effect.fn("KeyRemoval.cli")(function* (
  caller: Caller,
  input: typeof CliKeyRemovalsInput.Type,
) {
  const { organization } = yield* requireAccessById(caller, input.organizationId, "servers:shell");
  if (input.sign !== undefined) yield* signKeyRemoval(organization.id, caller.userId, input.sign);
  return yield* keyRemovals(organization.id, { discover: input.keys !== false });
});

export const hasKeyRemoval = Effect.fn("KeyRemoval.has")(function* (organizationId: string, userId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ userId: memberKeyRemoval.userId }).from(memberKeyRemoval)
    .where(ofRemoval({ organizationId, userId })).limit(1);
  return row !== undefined;
});
