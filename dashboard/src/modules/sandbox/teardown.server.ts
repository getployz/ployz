import "@tanstack/react-start/server-only";
import { and, eq, inArray, notExists, type SQL, sql } from "drizzle-orm";
import { Data, Effect } from "effect";
import { anonymousTeardown } from "#/modules/sandbox/tables";
import { StoreRefused } from "#/lib/refusal";
import { tokenRuns } from "#/modules/sandbox/claim-required.server";
import { user } from "#/modules/identity/tables";
import { member, organization } from "#/modules/organization/tables";
import { checkForgetServers, forgetServers } from "#/modules/machines/forget-servers.server";
import { removeOrganization } from "#/modules/organization-teardown/organization-removal.server";
import { organizationPairing } from "#/modules/runtime/tables";
import { analyticsSalt, analyticsSite } from "#/modules/web-analytics/tables";
import { Database } from "#/server/database.server";
import { checkedNow } from "#/db/tables";


/**
 * What one run finds. `claimed` is an Organization a person owns, alone or alongside the agent; `live` one whose
 * agent's token still runs; `lapsed` one past that token, with its first anonymous owner (who removes on Cloud's
 * behalf), its slug, whether a Cluster is paired, and the Projects the Store still lists.
 */
export type SandboxState =
  | { state: "gone" }
  | { state: "claimed" }
  | { state: "live" }
  | { state: "lapsed"; ownerId: string; slug: string; paired: boolean };

export type TeardownDid = "nothing" | "waited_on_servers" | "removed_organization";

export type TeardownStep = { organizationId: string; state: SandboxState["state"]; did: TeardownDid };

const step = (organizationId: string, state: SandboxState["state"], did: TeardownDid): TeardownStep => ({ organizationId, state, did });

/**
 * Whether the Organization `organizationId` names has lapsed: an anonymous agent owns it, no person does, and no
 * token of an agent owner still runs. The sweep's list and one run's state both read these three, so they agree.
 */
const lapsedParts = (organizationId: SQL) => ({
  agentOwned: sql`exists (
    select 1 from member where organization_id = ${organizationId} and role = 'owner'
      and exists (select 1 from "user" where id = member.user_id and is_anonymous))`,
  personOwned: sql`exists (
    select 1 from member where organization_id = ${organizationId} and role = 'owner'
      and exists (select 1 from "user" where id = member.user_id and not is_anonymous))`,
  tokenLive: sql`exists (
    select 1 from organization_token
    join member tm on tm.organization_id = organization_token.organization_id and tm.user_id = organization_token.user_id and tm.role = 'owner'
    join "user" tu on tu.id = organization_token.user_id
    where organization_token.organization_id = ${organizationId} and tu.is_anonymous and ${tokenRuns})`,
});

const lockedOrganizationState = Effect.fn("AnonymousTeardown.lockedState")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ slug: organization.slug }).from(organization)
    .where(eq(organization.id, organizationId)).for("update");
  if (row === undefined) return { state: "gone" } as const;
  const parts = lapsedParts(sql`${organizationId}::uuid`);
  const [held] = yield* drizzle.execute<{ agentOwned: boolean; personOwned: boolean; tokenLive: boolean }>(
    sql`select ${parts.agentOwned} as "agentOwned", ${parts.personOwned} as "personOwned", ${parts.tokenLive} as "tokenLive"`,
    "objects",
  );
  if (held === undefined || !held.agentOwned || held.personOwned) return { state: "claimed" } as const;
  if (held.tokenLive) return { state: "live" } as const;
  const [owner] = yield* drizzle.select({ userId: member.userId }).from(member)
    .innerJoin(user, eq(user.id, member.userId))
    .where(and(eq(member.organizationId, organizationId), eq(member.role, "owner"), eq(user.isAnonymous, true)))
    .orderBy(member.createdAt).limit(1);
  if (owner === undefined) return { state: "claimed" } as const;
  const [pairing] = yield* drizzle.select({ organizationId: organizationPairing.organizationId }).from(organizationPairing)
    .where(eq(organizationPairing.organizationId, organizationId));
  return { state: "lapsed", ownerId: owner.userId, slug: row.slug, paired: pairing !== undefined } as const;
});

const readOrganizationState = Effect.fn("AnonymousTeardown.readOrganizationState")(function* (organizationId: string) {
  const database = yield* Database;
  return yield* database.transaction(lockedOrganizationState(organizationId)).pipe(Effect.orDie);
});

const keptStep = Effect.fn("AnonymousTeardown.keptStep")(function* (organizationId: string) {
  const again = yield* readOrganizationState(organizationId);
  return again.state === "lapsed" ? null : step(organizationId, again.state, "nothing");
});

/** Where Organization `organizationId` stands. */
export const readSandboxState = readOrganizationState;

/**
 * One step towards an empty seat, re-deriving the state every time so a retry picks up where a crash left off: a
 * lapsed sandbox loses its Organization with every row that still names it and its agent. The removal asks the Servers
 * first. When they hold it up, Cloud probes them; once every probe for an hour since the last
 * answer reached none, Cloud forgets them and tries again, when `mayForget`. A claim that lands before any removal keeps
 * everything.
 */
export const tearDownStep = Effect.fn("AnonymousTeardown.step")(function* (organizationId: string, mayForget: boolean) {
  const found = yield* readSandboxState(organizationId);
  if (found.state !== "lapsed") return step(organizationId, found.state, "nothing");
  const tried = yield* removeSandbox(organizationId, found).pipe(Effect.catchTag("StoreRefused", Effect.succeed));
  if (!(tried instanceof StoreRefused) && tried.did !== "waited_on_servers") return tried;
  if (yield* waitOnServers(organizationId, mayForget)) {
    const again = yield* readSandboxState(organizationId);
    if (again.state !== "lapsed") return step(organizationId, again.state, "nothing");
    return yield* removeSandbox(organizationId, again);
  }
  if (tried instanceof StoreRefused) return yield* tried;
  return tried;
});

const removeSandbox = Effect.fn("AnonymousTeardown.removeSandbox")(function* (
  organizationId: string,
  found: Extract<SandboxState, { state: "lapsed" }>,
) {
  const kept = yield* keptStep(organizationId);
  if (kept) return kept;
  const caller = { userId: found.ownerId, organization: { id: organizationId, slug: found.slug }, role: "owner" as const };
  const removed = yield* removeOrganization(caller, organizationId, { deleting: deletingSandbox(organizationId) }).pipe(
    Effect.catchTag("SandboxKept", (kept) => Effect.succeed(step(organizationId, kept.state, "nothing"))),
  );
  if ("did" in removed) return removed;
  if (!removed.ok) return yield* new StoreRefused(removed.refusal);
  if (!removed.value.removed) {
    yield* Effect.logInfo("A lapsed sandbox waits on its Servers before its Organization goes.", { organizationId, servers: removed.value.servers });
    return step(organizationId, "lapsed", "waited_on_servers");
  }
  return step(organizationId, "lapsed", "removed_organization");
});

/**
 * Probes the Servers a lapsed sandbox's removal waits on and reports whether Cloud forgot them. The database clock
 * times it all: silence starts at the first probe that reaches none of them and ends at any answer, to a probe or to
 * the pairing's removal. Cloud forgets only once the current pairing has been silent an hour, so a pairing made since
 * starts its own hour. A sandbox that has waited a day on Servers that answer warns once.
 */
const waitOnServers = Effect.fn("AnonymousTeardown.waitOnServers")(function* (organizationId: string, mayForget: boolean) {
  const database = yield* Database;
  const waiting = yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const found = yield* lockedOrganizationState(organizationId);
    if (found.state !== "lapsed" || !found.paired) return null;
    yield* drizzle.insert(anonymousTeardown).values({ organizationId }).onConflictDoNothing();
    const [row] = yield* drizzle.select({
      due: sql<boolean>`${anonymousTeardown.silentSince} is not null and greatest(
        ${anonymousTeardown.silentSince}, ${organizationPairing.createdAt}, ${organizationPairing.removalAnsweredAt}
      ) <= ${checkedNow()} - interval '1 hour'`,
      stuck: sql<boolean>`${anonymousTeardown.waitingSince} <= ${checkedNow()} - interval '24 hours' and ${anonymousTeardown.warnedAt} is null`,
    }).from(anonymousTeardown)
      .leftJoin(organizationPairing, eq(organizationPairing.organizationId, anonymousTeardown.organizationId))
      .where(eq(anonymousTeardown.organizationId, organizationId));
    return row === undefined ? null : { ownerId: found.ownerId, ...row };
  })).pipe(Effect.orDie);
  if (waiting === null) return false;
  const { drizzle } = yield* Database;
  const forgetter = { userId: waiting.ownerId, organizationId };
  const forgets = waiting.due && mayForget;
  const probed = forgets ? yield* forgetServers(forgetter) : yield* checkForgetServers(forgetter);
  if (probed.ok) {
    yield* drizzle.update(anonymousTeardown).set({ silentSince: sql`coalesce(${anonymousTeardown.silentSince}, clock_timestamp())` })
      .where(eq(anonymousTeardown.organizationId, organizationId)).pipe(Effect.orDie);
    if (!forgets) return false;
    yield* Effect.logInfo("anonymous_server_forgotten", {
      organizationId, servers: probed.value.servers.map((server) => server.id),
    });
    return true;
  }
  yield* drizzle.update(anonymousTeardown).set({ silentSince: null })
    .where(eq(anonymousTeardown.organizationId, organizationId)).pipe(Effect.orDie);
  yield* Effect.logInfo("A lapsed sandbox's removal waits on its Servers.", { organizationId, refusal: probed.refusal });
  if (waiting.stuck) {
    yield* Effect.logWarning("A lapsed sandbox has waited a day on a Server that answers but never confirms its removal.", { organizationId, refusal: probed.refusal });
    yield* drizzle.update(anonymousTeardown).set({ warnedAt: sql`clock_timestamp()` })
      .where(eq(anonymousTeardown.organizationId, organizationId)).pipe(Effect.orDie);
  }
  return false;
});

class SandboxKept extends Data.TaggedError("SandboxKept")<{ readonly state: Exclude<SandboxState["state"], "lapsed"> }> {}

const deletingSandbox = (organizationId: string) => (drop: Effect.Effect<void, never, Database>) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const found = yield* lockedOrganizationState(organizationId);
  if (found.state !== "lapsed") return yield* new SandboxKept({ state: found.state });
  const agents = yield* drizzle.select({ userId: member.userId }).from(member)
    .innerJoin(user, eq(user.id, member.userId))
    .where(and(eq(member.organizationId, organizationId), eq(user.isAnonymous, true)));
  yield* drizzle.delete(analyticsSite).where(eq(analyticsSite.organizationId, organizationId));
  yield* drizzle.delete(analyticsSalt).where(eq(analyticsSalt.organizationId, organizationId));
  yield* drop;
  if (agents.length > 0) {
    yield* drizzle.delete(user).where(and(
      inArray(user.id, agents.map((agent) => agent.userId)),
      notExists(drizzle.select({ one: sql`1` }).from(member).where(eq(member.userId, user.id))),
    ));
  }
});

/** Organizations an anonymous agent alone owns whose every agent token has lapsed: the sweep's work list. */
export const listLapsedOrganizationIds = Effect.fn("AnonymousTeardown.listLapsed")(function* () {
  const { drizzle } = yield* Database;
  const parts = lapsedParts(sql`m.organization_id`);
  const rows = yield* drizzle.execute<{ id: string }>(sql`
    select distinct m.organization_id as id
    from member m
    join "user" u on u.id = m.user_id
    where m.role = 'owner' and u.is_anonymous and not ${parts.tokenLive} and not ${parts.personOwned}
    order by id`, "objects");
  return rows.map((row) => row.id);
});
