import "@tanstack/react-start/server-only";
import { generateKeyPairSync } from "node:crypto";
import { eq, sql } from "drizzle-orm";
import { Cause, Context, Effect, Exit, Layer, Scope, Semaphore } from "effect";
import { visitorKey } from "#/modules/agent/tables";
import { clusterRead } from "#/modules/runtime/organization-runtime.server";
import { loadOrganizationConnections } from "#/modules/runtime/connections.server";
import { Ployz, type PloyzSession } from "#/modules/runtime/ployz.server";
import { sha256Hex } from "#/lib/hash.server";
import { Database } from "#/server/database.server";
import { SecretEncryption } from "#/utils/encrypted-secret.server";

const CAPABILITY = /^ployz1:([A-Za-z0-9_-]{86})$/u;

/** A `ployz1:` capability starts with the Server's identity, then the client's seed. */
const SERVER_IDENTITY_BYTES = 32;

/** The capability that dials the Server `capability` names as the visitor key. */
export const visitorCapability = (capability: string, seed: Buffer) => {
  const body = CAPABILITY.exec(capability)?.[1];
  if (body === undefined) return null;
  const server = Buffer.from(body, "base64url").subarray(0, SERVER_IDENTITY_BYTES);
  return `ployz1:${Buffer.concat([server, seed]).toString("base64url")}`;
};

export type VisitorKey = { readonly publicKey: string; readonly createdAt: string; readonly trustCommand: string };

const shown = (row: { publicKey: string; createdAt: Date }): VisitorKey => ({
  publicKey: row.publicKey,
  createdAt: row.createdAt.toISOString(),
  trustCommand: `ployz key add --visitor ${row.publicKey}`,
});

export const readVisitorKey = Effect.fn("VisitorKey.read")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ publicKey: visitorKey.publicKey, createdAt: visitorKey.createdAt })
    .from(visitorKey).where(eq(visitorKey.organizationId, organizationId)).limit(1);
  return row === undefined ? null : shown(row);
});

/**
 * Make the Organization a new visitor key, replacing the one it had. Cloud keeps its seed; it reads nothing until a
 * person trusts the public key on their Servers, and a replaced key's trust is useless to Cloud, which forgot its seed.
 */
export const makeVisitorKey = Effect.fn("VisitorKey.make")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const encryption = yield* SecretEncryption;
  const { privateKey } = generateKeyPairSync("ed25519");
  const jwk = privateKey.export({ format: "jwk" });
  if (jwk.d === undefined || jwk.x === undefined) return yield* Effect.die(new Error("Node made an Ed25519 key without its parts."));
  const publicKey = Buffer.from(jwk.x, "base64url").toString("hex");
  const encryptedSeed = encryption.encrypt(jwk.d);
  const [row] = yield* drizzle.insert(visitorKey).values({ organizationId, publicKey, encryptedSeed })
    .onConflictDoUpdate({ target: visitorKey.organizationId, set: { publicKey, encryptedSeed, createdAt: sql`now()` } })
    .returning();
  if (row === undefined) return yield* Effect.die(new Error("The visitor key wasn't saved."));
  return shown(row);
});

export const forgetVisitorKey = Effect.fn("VisitorKey.forget")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  yield* drizzle.delete(visitorKey).where(eq(visitorKey.organizationId, organizationId));
});

/** Why a read through the visitor key didn't happen: the Organization has no key, or no Server is paired. */
export type NoVisitor = { readonly reason: "no_key" | "no_servers" };

/** What a visitor session dials, by Organization: a change to any of it means the open session dials the wrong thing. */
const visitorDial = Effect.fn("VisitorKey.dial")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(visitorKey).where(eq(visitorKey.organizationId, organizationId)).limit(1);
  if (row === undefined) return { none: "no_key" } as const;
  const seed = Buffer.from((yield* SecretEncryption).decrypt(row.encryptedSeed), "base64url");
  const access = yield* loadOrganizationConnections(organizationId);
  if (access.kind === "missing" || access.connections.length === 0) return { none: "no_servers" } as const;
  const connections = access.connections.flatMap((connection) => {
    const management = "management" in connection ? visitorCapability(connection.management, seed) : null;
    return management === null ? [] : [{ ...connection, management }];
  });
  const options = access.sealingPublicKey === null ? { connections } : { connections, expect: { sealingPublicKey: access.sealingPublicKey } };
  // The key, the pairing and every Server's identity and address: a rotated key, a Server joining or leaving, or a
  // new pairing changes it.
  const fingerprint = sha256Hex(JSON.stringify([row.publicKey, access.generation, access.sealingPublicKey, connections]));
  return { none: null, options, fingerprint } as const;
});

/** What opening a visitor session needs. */
type Dialing = Effect.Services<ReturnType<typeof visitorDial>> | Ployz;

/** How long an unused visitor session stays open. */
const IDLE_MS = 5 * 60_000;

type Kept = { readonly fingerprint: string; readonly session: PloyzSession; readonly scope: Scope.Closeable; usedAt: number };

/** A visitor read's answer, or why none: no key, no Servers, or Servers that didn't answer the key. */
export type VisitorRead<A> = { readonly answer: A } | { readonly refused: NoVisitor["reason"] | "untrusted" };

export interface VisitorSessionsService {
  /**
   * Run `use` on the Organization's visitor session, opening one only when none is open for what it dials now. Any
   * failure closes the session, so the next read dials again: the Servers may have dropped the key's trust.
   */
  readonly read: <A, E, R>(
    organizationId: string,
    use: (session: PloyzSession) => Effect.Effect<A, E, R>,
  ) => Effect.Effect<VisitorRead<A>, never, R | Dialing>;
}

/**
 * One session on the Organization's Servers that holds only the visitor key, kept between Remote MCP reads: every
 * Server refuses it any change, and refuses every read once the trust a person gave it expires. Remote MCP reads the
 * Cluster through nothing else.
 */
export class VisitorSessions extends Context.Service<VisitorSessions, VisitorSessionsService>()("ployz/VisitorSessions") {}

export const VisitorSessionsLive = Layer.effect(VisitorSessions, Effect.gen(function* () {
  const kept = new Map<string, Kept>();
  const opening = new Map<string, Semaphore.Semaphore>();
  const close = (organizationId: string, entry: Kept) => Effect.suspend(() => {
    if (kept.get(organizationId) === entry) kept.delete(organizationId);
    return Scope.close(entry.scope, Exit.void);
  });
  yield* Effect.addFinalizer(() => Effect.forEach([...kept], ([organizationId, entry]) => close(organizationId, entry), { discard: true }));
  const sweep = (now: number) => Effect.forEach(
    [...kept].filter(([, entry]) => now - entry.usedAt > IDLE_MS),
    ([organizationId, entry]) => close(organizationId, entry),
    { discard: true },
  );
  const session = (organizationId: string) => Effect.gen(function* () {
    const dial = yield* visitorDial(organizationId);
    const held = kept.get(organizationId);
    if (dial.none !== null) {
      if (held !== undefined) yield* close(organizationId, held);
      return { none: dial.none } as const;
    }
    if (held?.fingerprint === dial.fingerprint) return { kept: held } as const;
    if (held !== undefined) yield* close(organizationId, held);
    const scope = yield* Scope.make();
    const ployz = yield* Ployz;
    const opened = yield* ployz.connect(dial.options, { closeWithin: clusterRead }).pipe(
      clusterRead,
      Scope.provide(scope),
      Effect.onError(() => Scope.close(scope, Exit.void)),
    );
    const entry: Kept = { fingerprint: dial.fingerprint, session: opened, scope, usedAt: Date.now() };
    kept.set(organizationId, entry);
    return { kept: entry } as const;
  });
  const read = <A, E, R>(organizationId: string, use: (session: PloyzSession) => Effect.Effect<A, E, R>): Effect.Effect<VisitorRead<A>, never, R | Dialing> => Effect.gen(function* (): Effect.fn.Return<VisitorRead<A>, unknown, R | Dialing> {
    yield* sweep(Date.now());
    const lock = opening.get(organizationId) ?? Semaphore.makeUnsafe(1);
    opening.set(organizationId, lock);
    const opened = yield* lock.withPermits(1)(session(organizationId));
    if (opened.kept === undefined) return { refused: opened.none };
    const entry = opened.kept;
    entry.usedAt = Date.now();
    const answer = yield* use(entry.session).pipe(
      Effect.tapCause((cause) => Cause.hasInterruptsOnly(cause) ? Effect.void : close(organizationId, entry)),
    );
    return { answer };
  }).pipe(Effect.catch(() => Effect.succeed<VisitorRead<A>>({ refused: "untrusted" })));
  return { read };
}));

/** {@link VisitorSessionsService.read} on the running Cloud's sessions. */
export const visitorRead = <A, E, R>(organizationId: string, use: (session: PloyzSession) => Effect.Effect<A, E, R>) =>
  Effect.flatMap(VisitorSessions, (sessions) => sessions.read(organizationId, use));
