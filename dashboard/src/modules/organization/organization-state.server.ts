import "@tanstack/react-start/server-only";
import { passkey } from "#/modules/passkeys/tables";
import { and, eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import type { Actor, SessionActor } from "#/modules/identity/actor";
import { session, user } from "#/modules/identity/tables";
import { invitation, member, organization } from "#/modules/organization/tables";
import { listAccessibleOrganizations, requireAccess, SupportStaff } from "#/modules/organization/access.server";
import { refusalFor } from "#/modules/organization/permissions";
import { billingEnabled } from "#/server/capabilities.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { Conflict, Forbidden, NotFound, Unauthorized } from "#/server/public-error";
import { allocateUnique, getSlugWithSuffix } from "#/utils/slug";
import {
  type CreateOrganization,
  personalOrganizationBaseSlug,
  personalOrganizationName,
  type PersonalOrganizationUser,
  type RenameOrganization,
  type SyncOrganizationSlug,
} from "./organization-state";

export const getOrganizationSlugById = Effect.fn(
  "Organization.getOrganizationSlugById",
)(function* (organizationId: string) {
  const database = yield* Database;
  const rows = yield* database.drizzle
    .select({ slug: organization.slug })
    .from(organization)
    .where(eq(organization.id, organizationId))
    .limit(1);
  return rows[0]?.slug ?? null;
});

export const listOrganizationIds = Effect.fn(
  "Organization.listOrganizationIds",
)(function* () {
  const database = yield* Database;
  const rows = yield* database.drizzle
    .select({ id: organization.id })
    .from(organization);
  return rows.map((row) => row.id);
});

export const getFirstOrganizationIdForUser = Effect.fn(
  "Organization.getFirstOrganizationIdForUser",
)(function* (userId: string) {
  const database = yield* Database;
  const rows = yield* database.drizzle
    .select({ organizationId: member.organizationId })
    .from(member)
    .where(eq(member.userId, userId))
    .limit(1);
  return rows[0]?.organizationId ?? null;
});

/** `/cloud/<slug>` paths Cloud's own pages take. A base slug among them always gets a suffix. */
const RESERVED_SLUGS: ReadonlySet<string> = new Set(["account"]);

/** Inserts an Organization under the first free slug from `baseSlug`, owned by `userId`. */
const insertOrganization = Effect.fn("Organization.insertOrganization")(function* (
  userId: string,
  name: string,
  baseSlug: string,
) {
  const database = yield* Database;
  const created = yield* allocateUnique({
    tryAttempt: (attempt) =>
      Effect.gen(function* () {
        const rows = yield* database.drizzle
          .insert(organization)
          .values({ name, slug: getSlugWithSuffix(baseSlug, RESERVED_SLUGS.has(baseSlug) ? attempt + 1 : attempt) })
          .onConflictDoNothing()
          .returning({ id: organization.id, slug: organization.slug });
        return rows[0] ?? null;
      }),
    exhausted: new Conflict({
      message: `Could not allocate an organization slug for ${userId}.`,
    }),
  });
  yield* database.drizzle
    .insert(member)
    .values({ userId, organizationId: created.id, role: "owner" })
    .onConflictDoNothing();
  return created;
});

export const ensurePersonalOrganizationForUser = Effect.fn(
  "Organization.ensurePersonalOrganizationForUser",
)(function* (user: PersonalOrganizationUser) {
  const database = yield* Database;
  return yield* database.transaction(
    Effect.gen(function* () {
      const existing = yield* getFirstOrganizationIdForUser(user.id);
      if (existing !== null) return existing;
      const created = yield* insertOrganization(
        user.id,
        personalOrganizationName(user),
        personalOrganizationBaseSlug(user),
      );
      return created.id;
    }),
  );
});

/** A new Organization the actor owns; their session then acts in it. Returns its slug. */
export const createOrganization = Effect.fn("Organization.create")(function* (actor: SessionActor, input: CreateOrganization) {
  const database = yield* Database;
  const created = yield* database.transaction(insertOrganization(actor.userId, input.name, input.slug));
  yield* openOrganizationInSession(actor, created.id, created.slug);
  return created.slug;
});

/** A new name, by an owner or admin, never by a support visit. The slug, and so every address and URL, stays. */
export const renameOrganization = Effect.fn("Organization.rename")(function* (actor: Actor, input: RenameOrganization) {
  const access = yield* requireAccess(actor, input.organizationSlug, "org:settings");
  if (access.kind === "support") return yield* new Forbidden({ message: refusalFor("org:settings") });
  const { id } = access.organization;
  const { drizzle } = yield* Database;
  yield* drizzle.update(organization).set({ name: input.name }).where(eq(organization.id, id));
  return { name: input.name };
});

/** Points session `sessionId` of `userId` at the Organization. Returns the rows moved: none when the session has ended. */
const actInOrganization = Effect.fn("Organization.actIn")(function* (userId: string, sessionId: string, target: { readonly id: string; readonly slug: string }) {
  const { drizzle } = yield* Database;
  return yield* drizzle.update(session)
    .set({ activeOrganizationId: target.id, activeOrganizationSlug: target.slug, updatedAt: sql`now()` })
    .where(and(eq(session.id, sessionId), eq(session.userId, userId)))
    .returning({ id: session.id });
});

/**
 * Makes the Organization the one the actor's own session acts in. Their other sessions, another browser or a `ployz`
 * device, keep theirs: each chose its own.
 */
export const openOrganizationInSession = Effect.fn(
  "Organization.openOrganizationInSession",
)(function* (actor: SessionActor, organizationId: string, organizationSlug: string) {
  yield* actInOrganization(actor.userId, actor.credential.id, { id: organizationId, slug: organizationSlug });
});

/** Someone who once joined by invite already knows the Organization exists, so its name tells them nothing new. */
const formerOrganizationName = Effect.fn("Organization.formerOrganizationName")(function* (userId: string, organizationSlug: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ name: organization.name }).from(invitation)
    .innerJoin(organization, eq(organization.id, invitation.organizationId))
    .where(and(eq(invitation.acceptedByUserId, userId), eq(organization.slug, organizationSlug)))
    .limit(1);
  return row?.name ?? null;
});

export const getOrganizationState = Effect.fn(
  "Organization.getOrganizationState",
)(function* (actor: Actor, organizationSlug?: string) {
  const staff = yield* SupportStaff;
  const config = yield* AppConfig;
  const database = yield* Database;
  const { organizations, billing, passkeys } = yield* Effect.all({
    organizations: listAccessibleOrganizations(actor),
    billing: billingEnabled,
    passkeys: database.drizzle.select({ code: passkey.code }).from(passkey).where(eq(passkey.userId, actor.userId)).limit(1),
  }, { concurrency: "unbounded" });
  const accessible = organizationSlug !== undefined && organizations.some((organization) => organization.slug === organizationSlug);
  const activeOrganization = organizations.find((organization) => organization.slug === organizationSlug) ?? organizations[0] ?? null;
  return {
    formerOrganization: organizationSlug === undefined || accessible ? null : yield* formerOrganizationName(actor.userId, organizationSlug),
    billingEnabled: billing,
    uptimeEnabled: config.uptimeEnabled,
    /** Off outside a verify lab: no page signs the rule such a Service deploys under yet. */
    addFromGithub: config.verify.addFromGithub,
    /** Whether this Cloud has Ployz support at all, so the support switch means something. */
    supportAvailable: staff.available,
    /** Whether this person filed a passkey, which every Organization they belong to waits on. */
    hasPasskey: passkeys.length > 0,
    activeOrganization,
    organizations,
  };
});

export const syncOrganizationSlug = Effect.fn(
  "Organization.syncOrganizationSlug",
)(function* (actor: SessionActor, input: SyncOrganizationSlug) {
  const { kind, organization } = yield* requireAccess(actor, input.organizationSlug, "org:read");
  // Support visits; the session stays in the staff member's own Organization.
  if (kind === "member") {
    yield* openOrganizationInSession(actor, organization.id, input.organizationSlug);
  }
  return {
    organizationId: organization.id,
    organizationSlug: input.organizationSlug,
  };
});

/**
 * For an actor whose session acts in no Organization (theirs was deleted): their first Organization, else a new
 * personal one; their session then acts in it. Returns its slug.
 */
export const openOrCreateOrganization = Effect.fn("Organization.openOrCreate")(function* (actor: SessionActor) {
  const database = yield* Database;
  const [row] = yield* database.drizzle.select({ id: user.id, name: user.name, email: user.email }).from(user)
    .where(eq(user.id, actor.userId)).limit(1);
  if (!row) return yield* new NotFound({ message: "User not found." });
  const organizationId = yield* ensurePersonalOrganizationForUser(row);
  const slug = yield* getOrganizationSlugById(organizationId);
  if (!slug) return yield* new NotFound({ message: "Organization not found." });
  yield* openOrganizationInSession(actor, organizationId, slug);
  return slug;
});

/** A new Organization the user owns. Only session `sessionId` moves into it; the user's other sessions stay put. */
export const createOrganizationForSession = Effect.fn("Organization.createForSession")(function* (
  userId: string,
  sessionId: string,
  input: CreateOrganization,
) {
  const database = yield* Database;
  return yield* database.transaction(Effect.gen(function* () {
    const created = yield* insertOrganization(userId, input.name, input.slug);
    const moved = yield* actInOrganization(userId, sessionId, created);
    // The session ended mid-request: roll the Organization back with it.
    if (moved.length === 0) return yield* new Unauthorized();
    return { id: created.id, slug: created.slug, name: input.name };
  }));
});
