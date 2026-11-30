import "@tanstack/react-start/server-only";
import { and, eq, sql } from "drizzle-orm";
import { Context, Effect, Layer } from "effect";
import { type Actor, type Caller, callerEnvironment, callerOrSupportCan } from "#/modules/identity/actor";
import { FULL_GRANT, granted, OUTSIDE_ENVIRONMENT, type TokenGrant } from "#/modules/identity/token-grant";
import { member, organization } from "#/modules/organization/tables";
import { organizationSetup } from "#/modules/organization-setup/tables";
import { organizationSupportAccess } from "#/modules/support-access/tables";
import { Auth } from "#/modules/identity/auth.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { Forbidden, NotFound, Unauthorized } from "#/server/public-error";
import { RequestScope } from "#/server/request-scope.server";
import { can, type MemberRole, type Permission, permissionsOf, refusalFor, reads, type SupportShows } from "./permissions";

type OrganizationRef = { readonly id: string; readonly slug: string };

/** What an Access may do: its role's permissions narrowed by a token's grant, and the one Environment it may write by ID, if limited. */
type Held = { readonly permissions: Permission[]; readonly environment: string | undefined };

/**
 * A member acting in their Organization, or Ployz support in one that allows it, under the staff member's own user id.
 * Support reads only what `shows` lets it, as of this request.
 */
export type Access = Held & (
  | { readonly kind: "member"; readonly userId: string; readonly role: MemberRole; readonly organization: OrganizationRef }
  | { readonly kind: "support"; readonly userId: string; readonly organization: OrganizationRef; readonly shows: SupportShows }
);

/** What the gate reads about one Organization for one user. `role` is null when they aren't a member. */
type AccessFacts = {
  readonly organization: OrganizationRef;
  readonly role: MemberRole | null;
  readonly supportAllowed: boolean;
  readonly supportShows: SupportShows;
};

/**
 * Where a use of a permission lands, which a token's Environment must cover: `reads` touch none; `store` writes are
 * held to it by the Store; an `environment` write needs that Environment, by ID; an `organization` write lands in
 * none, so a token limited to an Environment may not make it. A permission that isn't a read lands in the Organization
 * unless its writer names an Environment.
 */
export type Lands = "reads" | "store" | "organization" | { readonly environment: string };

const landsOf = (permission: Permission): Lands => reads(permission) ? "reads" : "organization";

/** Why a token limited to Environment `environment` (an ID) may not make a use that `lands` there, or null when it may. */
export const beyondEnvironment = (environment: string | undefined, lands: Lands) => {
  if (environment === undefined || lands === "reads" || lands === "store") return null;
  if (lands !== "organization" && lands.environment === environment) return null;
  return OUTSIDE_ENVIRONMENT;
};

type Refused = { readonly kind: "forbidden"; readonly permission: Permission; readonly message: string };
type AccessDecision = Access | Refused | { readonly kind: "not_found" };

/**
 * The one rule: members by role; staff only while the Organization allows support. Outsiders learn nothing. A token
 * holds only what its grant leaves of its maker's role.
 */
export const admit = (input: {
  readonly userId: string;
  readonly facts: AccessFacts | null;
  readonly isStaff: boolean;
  readonly permission: Permission;
  readonly grant?: TokenGrant;
  readonly lands?: Lands | undefined;
}): AccessDecision => {
  const { userId, facts, isStaff, permission, grant = FULL_GRANT, lands = landsOf(permission) } = input;
  if (facts === null) return { kind: "not_found" };
  const hold = (role: MemberRole | "support"): Held | Refused => {
    if (!can(role, permission)) return { kind: "forbidden", permission, message: refusalOf(permission, "role") };
    const permissions = granted(permissionsOf(role), grant);
    if (!permissions.includes(permission)) return { kind: "forbidden", permission, message: refusalOf(permission, "grant") };
    const environment = grant.environment ?? undefined;
    const beyond = beyondEnvironment(environment, lands);
    if (beyond !== null) return { kind: "forbidden", permission, message: beyond };
    return { permissions, environment };
  };
  if (facts.role !== null) {
    const held = hold(facts.role);
    return "kind" in held ? held : { kind: "member", userId, role: facts.role, organization: facts.organization, ...held };
  }
  if (isStaff && facts.supportAllowed) {
    const held = hold("support");
    return "kind" in held ? held : { kind: "support", userId, organization: facts.organization, shows: facts.supportShows, ...held };
  }
  return { kind: "not_found" };
};

/** A refusal names the least role that holds `permission`, or, when the role holds it, the token's grant that doesn't. */
export const refusalOf = (permission: Permission, by: "role" | "grant" = "role") =>
  by === "grant"
    ? `This token's grant doesn't include ${permission}.`
    : refusalFor(permission);

/** Why `caller` doesn't hold `permission`, worded for its role or its token's grant, or null when it does. */
type Holder = Pick<Caller, "role" | "support"> & Partial<Pick<Caller, "credential">>;

export const lacksPermission = (caller: Holder, permission: Permission) => {
  if (callerOrSupportCan(caller, permission)) return null;
  return refusalOf(permission, callerOrSupportCan({ role: caller.role, support: caller.support }, permission) ? "grant" : "role");
};

/**
 * Why `caller` may not use `permission` where it `lands`, or null when it may: the permission, then a token's
 * Environments. Every Cloud writer admits through here or `requireAccess`, so a token limited to Environments can't
 * make a write that lands outside them.
 */
export const lacks = (caller: Holder, permission: Permission, lands: Lands = landsOf(permission)) =>
  lacksPermission(caller, permission)
    ?? beyondEnvironment(caller.credential === undefined ? undefined : callerEnvironment({ credential: caller.credential }), lands);

type SupportStaffService = {
  /** Whether this Cloud has any support staff, so the setting means something. */
  readonly available: boolean;
  readonly isStaff: (userId: string) => boolean;
};

export const supportStaffOf = (userIds: ReadonlyArray<string>): SupportStaffService => {
  const staff = new Set(userIds);
  return { available: staff.size > 0, isStaff: (userId) => staff.has(userId) };
};

/** Ployz support staff, from `PLOYZ_SUPPORT_STAFF_USER_IDS`. Nobody wherever no layer provides it (tests). */
export const SupportStaff = Context.Reference<SupportStaffService>("ployz/SupportStaff", {
  defaultValue: () => supportStaffOf([]),
});

export const SupportStaffLive = Layer.effect(
  SupportStaff,
  Effect.map(AppConfig, (config) => supportStaffOf(config.supportStaffUserIds)),
);

/** The Organization a gate names: by its URL slug or by id. */
type Which = { readonly slug: string } | { readonly id: string };

/** What the gate reads about `which` for `userId`, once per request (`RequestScope`); `admit` still decides per use. */
const readFacts = (userId: string, which: Which) => Effect.flatMap(RequestScope, (scope) => scope.once(
  "slug" in which ? `access\n${userId}\nslug\n${which.slug}` : `access\n${userId}\nid\n${which.id}`,
  Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const [row] = yield* drizzle
      .select({
        id: organization.id,
        slug: organization.slug,
        role: member.role,
        supportAllowed: organizationSupportAccess.allowed,
        variables: organizationSupportAccess.variables,
        configs: organizationSupportAccess.configs,
        logs: organizationSupportAccess.logs,
      })
      .from(organization)
      .leftJoin(member, and(eq(member.organizationId, organization.id), eq(member.userId, userId)))
      .leftJoin(organizationSupportAccess, eq(organizationSupportAccess.organizationId, organization.id))
      .where("slug" in which ? eq(organization.slug, which.slug) : eq(organization.id, which.id))
      .limit(1);
    if (row === undefined) return null;
    return {
      organization: { id: row.id, slug: row.slug },
      role: row.role,
      supportAllowed: row.supportAllowed ?? false,
      supportShows: { variables: row.variables ?? false, configs: row.configs ?? false, logs: row.logs ?? false },
    };
  }),
));

const gate = Effect.fn("Access.gate")(function* (actor: Actor, which: Which, permission: Permission, lands?: Lands) {
  const staff = yield* SupportStaff;
  const decision = admit({
    userId: actor.userId,
    facts: yield* readFacts(actor.userId, which),
    isStaff: staff.isStaff(actor.userId),
    permission,
    grant: actor.credential?.kind === "token" ? actor.credential.grant : FULL_GRANT,
    lands,
  });
  switch (decision.kind) {
    case "member":
    case "support":
      return decision;
    case "forbidden":
      return yield* new Forbidden({ message: decision.message, userFacing: true });
    case "not_found":
      return yield* new NotFound({ message: "The organization was not found." });
  }
});

/**
 * The actor's access to the Organization named `organizationSlug`: NotFound unless they may reach it at all. A write
 * lands in the Organization unless `lands` says otherwise.
 */
export const requireAccess = Effect.fn("Access.require")(function* (actor: Actor, organizationSlug: string, permission: Permission, lands?: Lands) {
  return yield* gate(actor, { slug: organizationSlug }, permission, lands);
});

export const requireAccessById = Effect.fn("Access.requireById")(function* (actor: Actor, organizationId: string, permission: Permission, lands?: Lands) {
  return yield* gate(actor, { id: organizationId }, permission, lands);
});

/** A route's signed-in user, gated on the Organization its URL names. */
export const authorizeRequest = Effect.fn("Access.authorizeRequest")(function* (headers: Headers, organizationSlug: string, permission: Permission) {
  const auth = yield* Auth;
  const session = yield* auth.getSession(headers);
  if (session === null) return yield* new Unauthorized();
  return yield* requireAccess({ userId: session.user.id }, organizationSlug, permission);
});

const organizationColumns = {
  id: organization.id,
  name: organization.name,
  slug: organization.slug,
  logo: organization.logo,
  /** Setup gates every page of the Organization until an owner or admin finishes it. */
  setupCompleted: sql<boolean>`${organizationSetup.completedAt} is not null`,
};

/**
 * The Organizations the actor may open: their own, then, for staff, every one that allows support. A listing is never a
 * grant; opening one re-runs the gate.
 */
export const listAccessibleOrganizations = Effect.fn("Access.listAccessibleOrganizations")(function* (actor: Actor) {
  const { drizzle } = yield* Database;
  const staff = yield* SupportStaff;
  const memberships = yield* drizzle
    .select(organizationColumns)
    .from(member)
    .innerJoin(organization, eq(member.organizationId, organization.id))
    .leftJoin(organizationSetup, eq(organizationSetup.organizationId, organization.id))
    .where(eq(member.userId, actor.userId))
    .orderBy(organization.name);
  const own = memberships.map((row) => ({ ...row, access: "member" as const }));
  if (!staff.isStaff(actor.userId)) return own;
  const ownIds = new Set(own.map((row) => row.id));
  const allowing = yield* drizzle
    .select(organizationColumns)
    .from(organizationSupportAccess)
    .innerJoin(organization, eq(organizationSupportAccess.organizationId, organization.id))
    .leftJoin(organizationSetup, eq(organizationSetup.organizationId, organization.id))
    .where(eq(organizationSupportAccess.allowed, true))
    .orderBy(organization.name);
  return [
    ...own,
    ...allowing.filter((row) => !ownIds.has(row.id)).map((row) => ({ ...row, access: "support" as const })),
  ];
});
