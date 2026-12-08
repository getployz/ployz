import "@tanstack/react-start/server-only";
import { and, asc, eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { oauthConsent } from "#/modules/identity/oauth-tables";
import { organizationToken, session, user } from "#/modules/identity/tables";
import { member, organization } from "#/modules/organization/tables";
import { sendInngestEvent } from "#/modules/inngest/client";
import { recordKeyRemoval } from "#/modules/key-removal/key-removal.server";
import { serverAccessRetireRequested } from "#/modules/machines/machines.events";
import { assignableRoles, can, type MemberRole, refusalFor as roleRefusal } from "#/modules/organization/permissions";
import { afterDatabaseCommit, Database } from "#/server/database.server";
import { Conflict, NotFound } from "#/server/public-error";

export const OWN = "Only an owner can make or remove an owner.";
export const OWNERLESS = "An Organization needs an owner. Make someone else an owner first.";

/** Whether `userId` is a member of the Organization. */
export const isMember = Effect.fn("Organization.isMember")(function* (userId: string, organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ userId: member.userId }).from(member)
    .where(and(eq(member.userId, userId), eq(member.organizationId, organizationId)))
    .limit(1);
  return row !== undefined;
});

/** Sessions of `userId` acting in the Organization move to the user's next Organization, or none. */
export const moveSessionsOutOf = Effect.fn("Organization.moveSessionsOutOf")(function* (organizationId: string, userId: string) {
  const { drizzle } = yield* Database;
  const [next] = yield* drizzle.select({ id: organization.id, slug: organization.slug }).from(member)
    .innerJoin(organization, eq(organization.id, member.organizationId))
    .where(eq(member.userId, userId)).orderBy(asc(member.createdAt)).limit(1);
  yield* drizzle.update(session)
    .set({ activeOrganizationId: next?.id ?? null, activeOrganizationSlug: next?.slug ?? null, updatedAt: sql`now()` })
    .where(and(eq(session.userId, userId), eq(session.activeOrganizationId, organizationId)));
});

/** Whether `userId` is an owner and the only one, so a change that takes their ownership would leave none. */
export const isLastOwner = (members: ReadonlyArray<{ userId: string; role: MemberRole }>, userId: string) =>
  members.some((row) => row.userId === userId && row.role === "owner")
  && !members.some((row) => row.role === "owner" && row.userId !== userId);

/** Why `askedBy` may not change a membership from or to the `touched` roles, or null when they may. */
const refusalFor = (members: ReadonlyArray<{ userId: string; role: MemberRole }>, askedBy: string, touched: ReadonlyArray<MemberRole>) => {
  const role = members.find((row) => row.userId === askedBy)?.role;
  if (role === undefined || !can(role, "members:manage")) return new Conflict({ message: roleRefusal("members:manage"), userFacing: true });
  if (!touched.every((one) => assignableRoles(role).includes(one))) return new Conflict({ message: OWN, userFacing: true });
  return null;
};

/**
 * The one place a membership ends. The user's Organization Tokens and agent connections there go with it, their
 * sessions acting there move to their next Organization or none, and their devices' holders on its Servers are retired
 * once it commits. Their passkeys and Devices stay trusted on its Servers until an owner or admin signs their removal. It refuses to remove the last owner. Locks the Organization's member rows, so a concurrent removal
 * or role change waits.
 */
export const removeMembership = Effect.fn("Organization.removeMembership")(function* (organizationId: string, userId: string, askedBy: string) {
  const database = yield* Database;
  yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const members = yield* drizzle.select({ userId: member.userId, role: member.role }).from(member)
      .where(eq(member.organizationId, organizationId)).orderBy(asc(member.userId)).for("update");
    const leaving = members.find((row) => row.userId === userId);
    if (leaving === undefined) return yield* new NotFound({ message: "That user is not a member of this Organization." });
    const refusal = askedBy === userId ? null : refusalFor(members, askedBy, [leaving.role]);
    if (refusal !== null) return yield* refusal;
    if (isLastOwner(members, userId)) {
      return yield* new Conflict({ message: OWNERLESS, userFacing: true });
    }
    yield* drizzle.delete(member).where(and(eq(member.organizationId, organizationId), eq(member.userId, userId)));
    yield* drizzle.delete(organizationToken)
      .where(and(eq(organizationToken.organizationId, organizationId), eq(organizationToken.userId, userId)));
    yield* drizzle.delete(oauthConsent).where(and(eq(oauthConsent.referenceId, organizationId), eq(oauthConsent.userId, userId)));
    yield* moveSessionsOutOf(organizationId, userId);
    yield* recordKeyRemoval(organizationId, userId);
    yield* afterDatabaseCommit(sendInngestEvent(serverAccessRetireRequested.create({})).pipe(
      Effect.catch((error) => Effect.logWarning("Server access retirement was not requested; the sweep does it.", error)),
    ));
  }));
});

export const listMembers = Effect.fn("Organization.listMembers")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  return yield* drizzle.select({ userId: member.userId, name: user.name, email: user.email, role: member.role, joinedAt: member.createdAt })
    .from(member).innerJoin(user, eq(user.id, member.userId))
    .where(eq(member.organizationId, organizationId)).orderBy(asc(member.createdAt));
});

/** Gives a member a new role. Locks the member rows in the order `removeMembership` does. */
export const setMemberRole = Effect.fn("Organization.setMemberRole")(function* (
  organizationId: string,
  userId: string,
  role: MemberRole,
  askedBy: string,
) {
  const database = yield* Database;
  yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const members = yield* drizzle.select({ userId: member.userId, role: member.role }).from(member)
      .where(eq(member.organizationId, organizationId)).orderBy(asc(member.userId)).for("update");
    const target = members.find((row) => row.userId === userId);
    if (target === undefined) return yield* new NotFound({ message: "That user is not a member of this Organization." });
    const refusal = refusalFor(members, askedBy, [target.role, role]);
    if (refusal !== null) return yield* refusal;
    if (role !== "owner" && isLastOwner(members, userId)) {
      return yield* new Conflict({ message: OWNERLESS, userFacing: true });
    }
    yield* drizzle.update(member).set({ role }).where(and(eq(member.organizationId, organizationId), eq(member.userId, userId)));
  }));
});
