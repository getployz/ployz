import "@tanstack/react-start/server-only";
import { generateKeyPairSync } from "node:crypto";
import { eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { visitorKey } from "#/modules/agent/tables";
import { clusterRead } from "#/modules/runtime/organization-runtime.server";
import { loadOrganizationConnections } from "#/modules/runtime/connections.server";
import { Ployz, type PloyzSession } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { SecretEncryption } from "#/utils/encrypted-secret.server";

/** How long a person's `ployz key add --visitor` trusts a visitor key: a Server refuses it after this. */
export const VISITOR_KEY_DAYS = 30;

const CAPABILITY = /^ployz1:([A-Za-z0-9_-]{86})$/u;

/** The capability that dials the Server a Cloud capability names, as the visitor key: that Server's identity, then the seed. */
export const visitorCapability = (capability: string, seed: Buffer) => {
  const body = CAPABILITY.exec(capability)?.[1];
  if (body === undefined) return null;
  const server = Buffer.from(body, "base64url").subarray(0, 32);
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

/**
 * A session on the Organization's Servers that holds only the visitor key: every Server refuses it any change, and
 * refuses every read once the trust a person gave it expires. Remote MCP reads the Cluster through nothing else.
 */
export const openVisitorSession = Effect.fn("VisitorKey.open")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(visitorKey).where(eq(visitorKey.organizationId, organizationId)).limit(1);
  if (row === undefined) return { reason: "no_key" } satisfies NoVisitor;
  const seed = Buffer.from((yield* SecretEncryption).decrypt(row.encryptedSeed), "base64url");
  const access = yield* loadOrganizationConnections(organizationId);
  if (access.kind === "missing" || access.connections.length === 0) return { reason: "no_servers" } satisfies NoVisitor;
  const connections = access.connections.flatMap((connection) => {
    const management = "management" in connection ? visitorCapability(connection.management, seed) : null;
    return management === null ? [] : [{ ...connection, management }];
  });
  const ployz = yield* Ployz;
  const options = access.sealingPublicKey === null ? { connections } : { connections, expect: { sealingPublicKey: access.sealingPublicKey } };
  return yield* ployz.connect(options, { closeWithin: clusterRead }).pipe(clusterRead);
});

export type VisitorSession = Exclude<Effect.Success<ReturnType<typeof openVisitorSession>>, NoVisitor>;

export const isVisitorSession = (opened: VisitorSession | NoVisitor): opened is PloyzSession => !("reason" in opened);

