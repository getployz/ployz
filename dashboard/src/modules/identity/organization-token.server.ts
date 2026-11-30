import "@tanstack/react-start/server-only";
import { randomBytes } from "node:crypto";
import { sha256Hex } from "#/lib/hash.server";
import { and, asc, eq, gt, isNull, like, notLike, or, sql } from "drizzle-orm";
import { Effect } from "effect";
import { decide } from "#/modules/policy/decide";
import type { Caller, TokenKind } from "#/modules/identity/actor";
import { readStore } from "#/modules/config-store/config-store.server";
import { requireClaimed } from "#/modules/sandbox/claim-required.server";
import { endSession, transactionWithAgentGrants } from "#/modules/identity/session-agents.server";
import { organizationToken, session, user } from "#/modules/identity/tables";
import { member } from "#/modules/organization/tables";
import { type BoundPreset, FULL_GRANT, grantLabel, presetGrant, type TokenGrant, type TokenPreset } from "#/modules/identity/token-grant";
import { Database } from "#/server/database.server";
import { NotFound, Validation } from "#/server/public-error";
import { DAY_MS } from "#/lib/time-range";
import { checkedNow } from "#/db/tables";

/** Marks a bearer as an Organization Token rather than a session token. */
export const ORGANIZATION_TOKEN_PREFIX = "ployz_";
/** The `ployz` CLI's User-Agent prefix; a session it started is a signed-in device. */
export const CLI_USER_AGENT_PREFIX = "ployz-cli/";

/** Session rows a `ployz login` started. */
export const isCliSession = like(session.userAgent, `${CLI_USER_AGENT_PREFIX}%`);
/** Every other session. SQL's NOT LIKE is never true for NULL, so a session with no user agent counts here outright. */
export const isNotCliSession = or(isNull(session.userAgent), notLike(session.userAgent, `${CLI_USER_AGENT_PREFIX}%`));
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

export const mintOrganizationTokenUnchecked = Effect.fn("OrganizationToken.mint")(function* (input: {
  readonly organizationId: string;
  readonly userId: string;
  readonly name: string;
  readonly kind: TokenKind;
  readonly expiresAt: Date;
  readonly grant?: TokenGrant;
}) {
  const database = yield* Database;
  const secret = `${ORGANIZATION_TOKEN_PREFIX}${randomBytes(32).toString("base64url")}`;
  const { grant = FULL_GRANT, ...row } = input;
  const [created] = yield* database.drizzle
    .insert(organizationToken)
    .values({
      ...row,
      permissions: grant.permissions === null ? null : [...grant.permissions],
      environmentId: grant.environment,
      secretHash: hashOrganizationTokenSecret(secret),
    })
    .returning({ id: organizationToken.id, kind: organizationToken.kind, expiresAt: organizationToken.expiresAt });
  if (created === undefined) return yield* Effect.die("insert returned no row");
  return { id: created.id, kind: created.kind, expiresAt: created.expiresAt, secret };
});

/** Makes a token in the Caller's Organization acting as the Caller. The secret is returned here and never again. */
export const createOrganizationToken = Effect.fn("OrganizationToken.create")(function* (
  caller: Caller,
  input: { readonly name: string; readonly expiresInDays: number; readonly kind?: TokenKind; readonly preset?: BoundPreset; readonly place?: string },
) {
  yield* requireClaimed(caller.organization.id, "mint_token");
  yield* requireSignedIn(caller);
  const grant = presetGrant(input.preset ?? { preset: "full" });
  const minted = yield* mintOrganizationTokenUnchecked({
    organizationId: caller.organization.id,
    userId: caller.userId,
    name: input.name,
    kind: caller.via === "agent" ? "agent" : (input.kind ?? "cli"),
    expiresAt: new Date(Date.now() + input.expiresInDays * DAY_MS),
    grant,
  });
  return {
    id: minted.id,
    name: input.name,
    kind: minted.kind,
    organization: caller.organization.slug,
    expires_at: minted.expiresAt.toISOString(),
    scope: grantLabel(grant, "you", input.place),
    secret: minted.secret,
  };
});

/**
 * A Deploy token's one Environment, by ID: the Environment with that name in the Project the request names, or in the
 * only Project that has one. Refused when none has it, when several do and no Project is named, or when it is Protected
 * and the Caller can't protect it: the token would deploy where its maker only asks.
 */
/** The Environment named `name`, in Project `project` when given or the one Project that has it, with its place as PROJECT/ENV. */
export const environmentNamed = Effect.fn("OrganizationToken.environmentNamed")(function* (organizationId: string, name: string, project?: string) {
  const { projects } = yield* readStore(organizationId, { query: "projects" });
  const named = projects.filter((listed) => listed.environments.includes(name) && (project === undefined || listed.name === project));
  const [found] = named;
  if (found === undefined) {
    const where = project === undefined ? "No Project here has an" : `${project} has no`;
    return yield* new Validation({ message: `${where} Environment named ${name}.`, userFacing: true });
  }
  if (named.length > 1) {
    return yield* new Validation({ message: `Several Projects have an Environment named ${name}; pass \`--project\` to pick one.`, userFacing: true });
  }
  const { environments } = yield* readStore(organizationId, { query: "environments", project: found.name });
  const environment = environments.find((listed) => listed.name === name);
  if (environment === undefined) {
    return yield* new Validation({ message: `${found.name} has no Environment named ${name}.`, userFacing: true });
  }
  return { id: environment.id, protected: environment.protected, place: `${found.name}/${name}` };
});

export const knownEnvironment = Effect.fn("OrganizationToken.knownEnvironment")(function* (caller: Caller, preset: TokenPreset) {
  if (preset.preset !== "deploy") return { preset };
  const environment = yield* environmentNamed(caller.organization.id, preset.environment, preset.project);
  if (environment.protected && decide({ ...caller, support: null }, "environments:protect").effect !== "allow") {
    return yield* new Validation({
      message: `${environment.place} is Protected; only an owner or admin can make a Deploy token for it.`,
      userFacing: true,
    });
  }
  return { preset: { preset: "deploy", environmentId: environment.id } as const, place: environment.place };
});

/** Each Environment's place as PROJECT/ENV, by ID, read from the Config Store's rows; a deleted one is left out. */
const placesOf = Effect.fn("OrganizationToken.placesOf")(function* (organizationId: string, ids: ReadonlyArray<string>) {
  if (ids.length === 0) return new Map<string, string>();
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.execute<{ id: string; project: string; environment: string }>(sql`
    select e.id, p.name as project, e.name as environment
    from config_environment e join config_project p on p.id = e.project_id
    where e.organization_id = ${organizationId} and e.id in (${sql.join(ids.map((id) => sql`${id}`), sql`, `)})`, "objects");
  return new Map(rows.map((row) => [row.id, `${row.project}/${row.environment}`]));
});

/** Owners and admins reach every token in the Organization; anyone else only their own. */
const tokensReachableBy = (caller: Caller) => {
  const inOrganization = eq(organizationToken.organizationId, caller.organization.id);
  return decide({ ...caller, support: null }, "tokens:manage").effect === "allow" ? inOrganization : and(inOrganization, eq(organizationToken.userId, caller.userId));
};

/** Who token `id` acts as, or null when the Caller can't reach it as `ployz token ls` lists it. */
export const tokenActor = Effect.fn("OrganizationToken.actor")(function* (caller: Caller, id: string) {
  const database = yield* Database;
  const [row] = yield* database.drizzle
    .select({
      name: organizationToken.name,
      kind: organizationToken.kind,
      role: member.role,
      permissions: organizationToken.permissions,
      environmentId: organizationToken.environmentId,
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
    credential: { kind: "token", id, grant: { permissions: row.permissions, environment: row.environmentId } },
    via: row.kind,
  } as const;
});

/** A teammate's name as `scope` carries it: a CLI before 0.3.2 prints `scope` raw, so no control character reaches a terminal. */
const printable = (name: string) => name.replace(/\p{Cc}/gu, "");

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
      environmentId: organizationToken.environmentId,
      owner: { id: user.id, name: user.name, email: user.email },
    })
    .from(organizationToken)
    .innerJoin(user, eq(user.id, organizationToken.userId))
    .where(tokensReachableBy(caller))
    .orderBy(asc(organizationToken.createdAt), asc(organizationToken.id));
  const places = yield* placesOf(caller.organization.id, tokens.flatMap((token) => token.environmentId === null ? [] : [token.environmentId]));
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
          { permissions: token.permissions, environment: token.environmentId },
          you ? "you" : printable(token.owner.name || token.owner.email),
          token.environmentId === null ? undefined : places.get(token.environmentId),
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
