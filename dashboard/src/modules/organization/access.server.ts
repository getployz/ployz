import "@tanstack/react-start/server-only";
import { and, eq, sql } from "drizzle-orm";
import { Context, Effect, Layer } from "effect";
import { type Actor, callerPermissions } from "#/modules/identity/actor";
import { member, organization } from "#/modules/organization/tables";
import { organizationSetup } from "#/modules/organization-setup/tables";
import { organizationSupportAccess } from "#/modules/support-access/tables";
import { Auth } from "#/modules/identity/auth.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { Forbidden, NotFound, Unauthorized } from "#/server/public-error";
import { RequestScope } from "#/server/request-scope.server";
import { decide, type Lands } from "#/modules/policy/decide";
import type { MemberRole, Permission, SupportShows } from "./permissions";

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

/**
 * The one rule for reaching an Organization: members by role, staff only while it allows support; outsiders learn
 * nothing. What they may do there is `decide`'s.
 */
const gate = Effect.fn("Access.gate")(function* (actor: Actor, which: Which, permission: Permission, lands?: Lands) {
  const staff = yield* SupportStaff;
  const facts = yield* readFacts(actor.userId, which);
  if (facts === null) return yield* new NotFound({ message: "The organization was not found." });
  const support = facts.role === null && staff.isStaff(actor.userId) && facts.supportAllowed ? facts.supportShows : null;
  if (facts.role === null && support === null) return yield* new NotFound({ message: "The organization was not found." });
  const who = { role: facts.role, support, credential: actor.credential };
  const decision = decide(who, permission, { lands });
  if (decision.effect === "deny") return yield* new Forbidden({ message: decision.reason, userFacing: true });
  const held = {
    permissions: callerPermissions(who),
    environment: actor.credential?.kind === "token" ? actor.credential.grant.environment ?? undefined : undefined,
  };
  return facts.role !== null
    ? { kind: "member", userId: actor.userId, role: facts.role, organization: facts.organization, ...held } satisfies Access
    : { kind: "support", userId: actor.userId, organization: facts.organization, shows: facts.supportShows, ...held } satisfies Access;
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
};

/** Onboarding is the founder's: the Organization's first member sees it until it's finished; someone invited never does. */
const onboarding = sql<boolean>`${organizationSetup.completedAt} is null and not exists (
  select 1 from ${member} as earlier
  where earlier.organization_id = ${member.organizationId} and earlier.created_at < ${member.createdAt}
)`;

/**
 * The Organizations the actor may open: their own, then, for staff, every one that allows support. A listing is never a
 * grant; opening one re-runs the gate.
 */
export const listAccessibleOrganizations = Effect.fn("Access.listAccessibleOrganizations")(function* (actor: Actor) {
  const { drizzle } = yield* Database;
  const staff = yield* SupportStaff;
  const memberships = yield* drizzle
    .select({ ...organizationColumns, onboarding })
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
    .where(eq(organizationSupportAccess.allowed, true))
    .orderBy(organization.name);
  return [
    ...own,
    ...allowing.filter((row) => !ownIds.has(row.id)).map((row) => ({ ...row, onboarding: false, access: "support" as const })),
  ];
});
