import "@tanstack/react-start/server-only";
import { createHash, randomBytes } from "node:crypto";
import { sha256Hex } from "#/lib/hash.server";
import { and, asc, eq, gt, like } from "drizzle-orm";
import { Effect } from "effect";
import { decide } from "#/modules/policy/decide";
import { type Caller, ciGrant, FULL_GRANT, grantLabel, type TokenGrant, type TokenKind } from "#/modules/identity/actor";
import { requireClaimed } from "#/modules/sandbox/claim-required.server";
import { endSession, transactionWithAgentGrants } from "#/modules/identity/session-agents.server";
import { organizationToken, session, user } from "#/modules/identity/tables";
import { member } from "#/modules/organization/tables";
import { environmentOf } from "#/modules/places/places";
import { Database } from "#/server/database.server";
import { NotFound, Validation } from "#/server/public-error";
import { DAY_MS } from "#/lib/time-range";
import { checkedNow } from "#/db/tables";

/** Marks a bearer as a Cloud token rather than a session token. */
export const ORGANIZATION_TOKEN_PREFIX = "ployz_";
/** The `ployz` CLI's User-Agent prefix; a session it started is a signed-in device. */
export const CLI_USER_AGENT_PREFIX = "ployz-cli/";

/** Session rows a `ployz login` started. */
export const isCliSession = like(session.userAgent, `${CLI_USER_AGENT_PREFIX}%`);
export const isCliUserAgent = (userAgent: string | null) => userAgent?.startsWith(CLI_USER_AGENT_PREFIX) ?? false;

export function hashOrganizationTokenSecret(secret: string) {
  return sha256Hex(secret);
}

/**
 * Only a signed-in person manages credentials. A token that could mint tokens would outlive its own revocation
 * through the ones it made, and one that could revoke would let a leaked secret lock its Organization out of CI.
 */
export const requireSignedIn = (caller: Caller) =>
  caller.credential.kind === "session"
    ? Effect.void
    : Effect.fail(new Validation({ message: "Only a signed-in person can make or revoke tokens; run `ployz login`.", userFacing: true }));

type NewTokenRow = {
  readonly organizationId: string;
  readonly userId: string;
  readonly name: string;
  readonly kind: TokenKind;
  readonly expiresAt: Date;
  readonly grant?: TokenGrant;
};

/** Keeps a token by the hash of its secret; null when a token with that hash is already kept. */
const insertToken = Effect.fn("OrganizationToken.insert")(function* (input: NewTokenRow, secretHash: string) {
  const database = yield* Database;
  const { grant = FULL_GRANT, ...row } = input;
  const [created] = yield* database.drizzle
    .insert(organizationToken)
    .values({
      ...row,
      permissions: grant.permissions === null ? null : [...grant.permissions],
      namespace: grant.environment,
      secretHash,
    })
    .onConflictDoNothing({ target: organizationToken.secretHash })
    .returning({ id: organizationToken.id, kind: organizationToken.kind, expiresAt: organizationToken.expiresAt });
  return created ?? null;
});

/** Makes a token whose secret Cloud makes, and returns the secret here and never again. */
export const mintOrganizationTokenUnchecked = Effect.fn("OrganizationToken.mint")(function* (input: NewTokenRow) {
  const secret = `${ORGANIZATION_TOKEN_PREFIX}${randomBytes(32).toString("base64url")}`;
  const created = yield* insertToken(input, hashOrganizationTokenSecret(secret));
  if (created === null) return yield* Effect.die("insert returned no row");
  return { ...created, secret };
});

/** Keeps a key's derived token apart from every other use of its seed, as `ployz` does. */
const KEY_TOKEN_DOMAIN = "ployz ci key cloud token v1\0";

/** The Cloud token a key's seed acts in Cloud with, as `ployz` derives it from `PLOYZ_KEY`. */
export const keyToken = (seed: Uint8Array) =>
  `${ORGANIZATION_TOKEN_PREFIX}${createHash("sha256").update(KEY_TOKEN_DOMAIN).update(seed).digest("base64url")}`;

/** Makes a key whose seed Cloud makes, as an Agent sandbox's, keeping only its token's hash, and returns the seed here and never again. */
export const mintKeyUnchecked = Effect.fn("OrganizationToken.mintKey")(function* (input: NewTokenRow) {
  const seed = randomBytes(32);
  const created = yield* insertToken(input, hashOrganizationTokenSecret(keyToken(seed)));
  if (created === null) return yield* Effect.die("insert returned no row");
  return { ...created, key: seed.toString("hex") };
});

/**
 * Makes a token in the Caller's Organization acting as the Caller: an agent login's, whose secret is returned here and
 * never again, or a CI key's, from the hash of the token the key derives, held to the key's one Environment when it
 * names one. Cloud makes no other token.
 */
export const createOrganizationToken = Effect.fn("OrganizationToken.create")(function* (
  caller: Caller,
  input: {
    readonly name: string;
    readonly expiresInDays: number;
    readonly kind: TokenKind;
    readonly secretHash?: string | undefined;
    readonly environment?: { readonly id: string; readonly place: string } | undefined;
  },
) {
  yield* requireClaimed(caller.organization.id, "mint_token");
  yield* requireSignedIn(caller);
  const kind = caller.via === "agent" ? "agent" : input.kind;
  const row = {
    organizationId: caller.organization.id,
    userId: caller.userId,
    name: input.name,
    kind,
    expiresAt: new Date(Date.now() + input.expiresInDays * DAY_MS),
    grant: kind === "cli" ? ciGrant(input.environment?.id ?? null) : FULL_GRANT,
  };
  const made = (minted: { readonly id: string; readonly kind: TokenKind; readonly expiresAt: Date }) => ({
    id: minted.id,
    name: input.name,
    kind: minted.kind,
    organization: caller.organization.slug,
    expires_at: minted.expiresAt.toISOString(),
    scope: grantLabel(row.grant, "you", input.environment?.place),
  });
  if (kind === "agent") {
    const minted = yield* mintOrganizationTokenUnchecked(row);
    return { ...made(minted), secret: minted.secret };
  }
  if (input.secretHash === undefined) {
    return yield* new Validation({ message: "Cloud makes tokens only for CI keys and agent logins. Make a CI key with `ployz key add --ci --env ENV`.", userFacing: true });
  }
  // A CI key's token is the one the key derives, which Cloud never sees: only its hash is kept.
  const minted = yield* insertToken(row, input.secretHash).pipe(Effect.orDie);
  if (minted === null) return yield* new Validation({ message: "Ployz Cloud already knows this key. No changes made.", userFacing: true });
  return made(minted);
});

/** A CI key's one Environment: refused, since Cloud doesn't know which Environments the Organization has. */
export const ciEnvironment = (_caller: Caller, _id: string) =>
  Effect.fail(new Validation({ message: "Cloud can't scope a key to an Environment now. No changes made.", userFacing: true }));

/** Owners and admins reach every token in the Organization; anyone else only their own. */
const tokensReachableBy = (caller: Caller) => {
  const inOrganization = eq(organizationToken.organizationId, caller.organization.id);
  return decide({ ...caller, support: null }, "tokens:manage").effect === "allow" ? inOrganization : and(inOrganization, eq(organizationToken.userId, caller.userId));
};

/** Who token `id` acts as, or null when the Caller can't reach it as Organization → Tokens lists it. */
export const tokenActor = Effect.fn("OrganizationToken.actor")(function* (caller: Caller, id: string) {
  const database = yield* Database;
  const [row] = yield* database.drizzle
    .select({
      name: organizationToken.name,
      kind: organizationToken.kind,
      role: member.role,
      permissions: organizationToken.permissions,
      namespace: organizationToken.namespace,
      expiresAt: organizationToken.expiresAt,
    })
    .from(organizationToken)
    .innerJoin(member, and(eq(member.organizationId, organizationToken.organizationId), eq(member.userId, organizationToken.userId)))
    .where(and(tokensReachableBy(caller), eq(organizationToken.id, id)))
    .limit(1);
  if (row === undefined) return null;
  return {
    name: row.name,
    expired: row.expiresAt <= new Date(),
    role: row.role,
    support: null,
    credential: { kind: "token", id, grant: { permissions: row.permissions, environment: row.namespace }, made: row.kind },
    via: row.kind,
  } as const;
});

/** A teammate's name as `scope` carries it: a CLI before 0.3.2 prints `scope` raw, so no control character reaches a terminal. */
const printable = (name: string) => name.replace(/\p{Cc}/gu, "");

/** A Deploy token's Environment as PROJECT/ENV, or its bare Namespace when it spells none. */
const placeLabel = (namespace: string | null) => {
  if (namespace === null) return undefined;
  const place = environmentOf(namespace);
  return place === null ? namespace : `${place.project}/${place.environment}`;
};

/** The tokens the Caller can revoke, expired ones included, and the Caller's own signed-in devices. */
export const listCredentials = Effect.fn("OrganizationToken.list")(function* (caller: Caller) {
  const database = yield* Database;
  const now = new Date();
  const tokens = yield* database.drizzle
    .select({
      id: organizationToken.id,
      name: organizationToken.name,
      kind: organizationToken.kind,
      createdAt: organizationToken.createdAt,
      expiresAt: organizationToken.expiresAt,
      permissions: organizationToken.permissions,
      namespace: organizationToken.namespace,
      role: member.role,
      owner: { id: user.id, name: user.name, email: user.email },
    })
    .from(organizationToken)
    .innerJoin(user, eq(user.id, organizationToken.userId))
    .leftJoin(member, and(eq(member.organizationId, organizationToken.organizationId), eq(member.userId, organizationToken.userId)))
    .where(tokensReachableBy(caller))
    .orderBy(asc(organizationToken.createdAt), asc(organizationToken.id));
  const devices = yield* database.drizzle
    .select({ id: session.id, createdAt: session.createdAt, expiresAt: session.expiresAt })
    .from(session)
    .where(and(
      eq(session.userId, caller.userId),
      isCliSession,
      gt(session.expiresAt, checkedNow()),
    ))
    .orderBy(asc(session.createdAt), asc(session.id));
  return {
    tokens: tokens.map((token) => {
      const you = token.owner.id === caller.userId;
      return {
        id: token.id,
        name: token.name,
        kind: token.kind,
        scope: grantLabel(
          { permissions: token.permissions, environment: token.namespace },
          you ? "you" : printable(token.owner.name || token.owner.email),
          placeLabel(token.namespace),
        ),
        owner: { ...token.owner, you },
        created_at: token.createdAt.toISOString(),
        expires_at: token.expiresAt.toISOString(),
        expired: token.expiresAt <= now,
        current: caller.credential.id === token.id,
      };
    }),
    devices: devices.map((device) => ({
      id: device.id,
      created_at: device.createdAt.toISOString(),
      expires_at: device.expiresAt.toISOString(),
      current: caller.credential.id === device.id,
    })),
  };
});

/** Revokes a token the Caller can reach or one of the Caller's signed-in devices, at once. */
export const revokeCredential = Effect.fn("OrganizationToken.revoke")(function* (caller: Caller, id: string) {
  yield* requireSignedIn(caller);
  const database = yield* Database;
  const token = yield* database.drizzle
    .delete(organizationToken)
    .where(and(eq(organizationToken.id, id), tokensReachableBy(caller)))
    .returning({ id: organizationToken.id });
  if (token.length > 0) return { id, kind: "token" as const };
  const cliDevice = and(eq(session.id, id), eq(session.userId, caller.userId), isCliSession);
  // Checked before the lock too, so an unknown id waits on no member's grants.
  const [known] = yield* database.drizzle.select({ id: session.id }).from(session).where(cliDevice).limit(1);
  const device = known !== undefined && (yield* transactionWithAgentGrants(caller.userId, Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const [ending] = yield* drizzle.select({ id: session.id }).from(session).where(cliDevice).for("update");
    if (ending === undefined) return false;
    yield* endSession(caller.userId, ending.id);
    return true;
  })));
  if (device) return { id, kind: "device" as const };
  return yield* new NotFound({ message: "No such token or signed-in device." });
});
