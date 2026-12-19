import { it } from "@effect/vitest";
import { and, eq } from "drizzle-orm";
import { Effect, Layer } from "effect";
import { expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { callCloud } from "#/modules/agent/call-cloud.server";
import { hasApprover } from "#/modules/operations/gate.server";
import { createCustomerPortal } from "#/modules/billing/billing.server";
import { cliRefusalResponse } from "#/server/public-error";
import { StoreRefused } from "#/lib/refusal";
import { startGithubConnect } from "#/modules/github/github-connect.server";
import type { Caller } from "#/modules/identity/actor";
import { type ClaimedAction, claimUrlFor, requireClaimed } from "#/modules/sandbox/claim-required.server";
import { mintOrganizationTokenUnchecked } from "#/modules/identity/organization-token.server";
import { organizationToken, user } from "#/modules/identity/tables";
import { invitation, member } from "#/modules/organization/tables";
import { makePloyzLayer } from "#/modules/runtime/ployz.server";
import { createInvite } from "#/modules/organization/invitation.server";
import { cliReply } from "#/routes/api/cli/-cli.handler";
import { githubConnectResponse } from "#/routes/api/github/-connect.handler";
import { Auth, AuthLive, type AuthService, type AuthSession } from "#/modules/identity/auth.server";
import { Database } from "#/server/database.server";
import { seedStoreOrganization, storeTestCloudWith } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000c501";
const EVERY_ACTION = { add_domain: true, mint_token: true, invite: true, billing: true, github_connect: true } satisfies Record<ClaimedAction, true>;
const ACTIONS = Object.keys(EVERY_ACTION) as ReadonlyArray<ClaimedAction>;

const noServers = makePloyzLayer({ connect: async () => { throw new Error("Endpoint unavailable"); } });

type CliBody = { name: string; expires_in_days: number };
type Reply = {
  error?: { code: string; message: string; details: { claim_url?: string; action?: string } | null };
  domain?: { kind: string; hostname: string | null };
  domains?: ReadonlyArray<{ kind: string; hostname: string | null }>;
};

const shop = Effect.fn(function* (anonymous: boolean, env?: Readonly<Record<string, string>>) {
  const services = yield* storeTestCloudWith(Layer.merge(AuthLive, noServers), { env });
  const provided = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services));
  const userId = yield* provided(seedStoreOrganization(ORGANIZATION));
  const caller: Caller = { userId, organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: "session-1" }, role: "owner", support: null, via: "cli" };
  const { secret } = yield* provided(mintOrganizationTokenUnchecked({ organizationId: ORGANIZATION, userId, name: "agent", kind: "agent", expiresAt: new Date(Date.now() + 86_400_000) }));
  if (anonymous) {
    yield* provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.update(user).set({ isAnonymous: true }).where(eq(user.id, userId));
    }));
  }
  const send = (path: string, method: string, body?: CliBody) => provided(Effect.gen(function* () {
    const init: RequestInit = { method, headers: { "content-type": "application/json", authorization: `Bearer ${secret}` } };
    if (body !== undefined) init.body = JSON.stringify(body);
    const response = yield* cliReply(new Request(`http://localhost:3000/api/${path}`, init));
    const reply = response instanceof Response ? response : Response.json(response);
    return { status: reply.status, json: (yield* Effect.promise(() => reply.json())) as Reply };
  }));
  const count = (table: typeof organizationToken | typeof invitation) => provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    return (yield* drizzle.select({ id: table.id }).from(table).where(eq(table.organizationId, ORGANIZATION))).length;
  }));
  return { provided, caller, userId, send, count };
});

it.live("an anonymous Organization is refused every claimed action with a 403 that names its claim URL", () =>
  Effect.gen(function* () {
    const { provided } = yield* shop(true);
    const claimUrl = yield* provided(claimUrlFor(ORGANIZATION));
    expect(claimUrl).toMatch(/^http:\/\/localhost:3000\/claim\/[\w-]{43}$/);
    expect(yield* provided(claimUrlFor(ORGANIZATION))).toBe(claimUrl);
    for (const action of ACTIONS) {
      const refused = yield* provided(Effect.flip(requireClaimed(ORGANIZATION, action)));
      if (!(refused instanceof StoreRefused)) return yield* Effect.die(refused);
      expect(refused.refusal).toMatchObject({ code: "claim_required", details: { claim_url: claimUrl, action } });
      expect(cliRefusalResponse(refused.refusal).status).toBe(403);
    }
  }));

it.live("an Organization with no owner is refused every claimed action and still asks for approval", () =>
  Effect.gen(function* () {
    const { provided } = yield* shop(false);
    yield* provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.delete(member).where(and(eq(member.organizationId, ORGANIZATION), eq(member.role, "owner")));
    }));
    for (const action of ACTIONS) {
      expect(yield* provided(Effect.flip(requireClaimed(ORGANIZATION, action)))).toMatchObject({ _tag: "StoreRefused", code: "claim_required" });
    }
    expect(yield* provided(hasApprover(ORGANIZATION))).toBe(true);
  }));

it.live("an anonymous Organization's agent asking for GitHub gets the claim URL, not a connect link", () =>
  Effect.gen(function* () {
    const { provided, caller } = yield* shop(true);
    const claimUrl = yield* provided(claimUrlFor(ORGANIZATION));
    expect(yield* provided(callCloud({ ...caller, via: "agent" }, { ask: { query: "github_connection", workflows: false } }))).toMatchObject({
      ok: false,
      refusal: { code: "claim_required", details: { claim_url: claimUrl, action: "github_connect" } },
    });
  }));

it.live("an anonymous Organization's GitHub connect page links its claim URL", () =>
  Effect.gen(function* () {
    const { provided, userId } = yield* shop(true);
    const claimUrl = yield* provided(claimUrlFor(ORGANIZATION));
    const session = asTestDouble<AuthService>()({ getSession: () => Effect.succeed(asTestDouble<AuthSession>()({ user: { id: userId } })) });
    const page = yield* provided(githubConnectResponse(new Request("http://localhost:3000/api/github/connect?organization=shop")).pipe(
      Effect.provideService(Auth, session),
    ));
    expect(page.status).toBe(403);
    expect(yield* Effect.promise(() => page.text())).toContain(`<a href="${claimUrl}"`);
  }));

it.live("an anonymous Organization can't invite, open the billing portal, or start a GitHub connect", () =>
  Effect.gen(function* () {
    const { provided, userId, count } = yield* shop(true);
    const code = <A, E extends { _tag: string }, R>(effect: Effect.Effect<A, E, R>) =>
      provided(Effect.flip(effect)).pipe(Effect.map((error) => error._tag === "StoreRefused" && "refusal" in error ? (error.refusal as { code: string }).code : error._tag));
    expect(yield* code(createInvite(ORGANIZATION, userId, { email: "bob@example.test", role: "member" }))).toBe("claim_required");
    expect(yield* count(invitation)).toBe(0);
    expect(yield* code(createCustomerPortal({ userId }, { organizationSlug: "shop" }))).toBe("claim_required");
    expect(yield* code(startGithubConnect({ userId }, "shop", false))).toBe("claim_required");
  }));
