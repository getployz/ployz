import { it } from "@effect/vitest";
import { ConfigProvider, Effect, Layer } from "effect";
import { expect } from "vitest";
import type { PageContext } from "#/modules/agent/page-context";
import { agentPersistence } from "#/modules/agent/persistence.server";
import { resolveCaller } from "#/modules/identity/caller.server";
import { createOrganizationToken, hashOrganizationTokenSecret } from "#/modules/identity/organization-token.server";
import { member } from "#/modules/organization/tables";
import { handleAgentChat } from "#/routes/api/agent/$organizationSlug/-chat.handler";
import { Auth, AuthLive } from "#/modules/identity/auth.server";
import { Database } from "#/server/database.server";
import { encodePublicError, statusForPublicError } from "#/server/public-error";
import { storeTestCloudWith } from "#/test/store-cloud";

const origin = "http://localhost:3000";

/** A browser session for `name`, active in their personal Organization. */
const signUp = Effect.fn(function* (name: string) {
  const auth = yield* Auth;
  const response = yield* auth.handler(new Request(`${origin}/api/auth/sign-up/email`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ email: `${name}@example.test`, name, password: "correct-horse-battery-staple" }),
  }));
  expect(response.status).toBe(200);
  const cookie = response.headers.get("set-cookie")?.split(";", 1)[0] ?? expect.fail("no session cookie");
  const caller = yield* resolveCaller(new Headers({ authorization: `Bearer ${response.headers.get("set-auth-token")}` }));
  return { cookie, caller };
});

/** The headers the browser sends with the sidebar's own requests. */
const sidebar = (cookie: string) => ({ cookie, "sec-fetch-site": "same-origin" });

/** What the sidebar posts for one turn, and the status and stream it gets back. */
const reply = Effect.fn(function* (slug: string, headers: Readonly<Record<string, string>>, threadId: string, forwardedProps: { readonly page?: PageContext } = {}) {
  const request = new Request(`${origin}/api/agent/${slug}/chat`, {
    method: "POST",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify({ threadId, runId: crypto.randomUUID(), messages: [{ id: crypto.randomUUID(), role: "user", content: "hello" }], tools: [], context: [], forwardedProps }),
  });
  return yield* handleAgentChat(request, slug).pipe(
    Effect.flatMap((response) => Effect.promise(() => response.text()).pipe(Effect.map((body) => ({ status: response.status, body })))),
    Effect.catch((error) => Effect.succeed({ status: statusForPublicError(encodePublicError(error)), body: "" })),
  );
});

const chat = (slug: string, headers: Readonly<Record<string, string>>, threadId: string) =>
  reply(slug, headers, threadId).pipe(Effect.map(({ status }) => status));

/** `body` against a fresh Cloud whose sidebar reads `env`: the stub model unless a test says otherwise. `cloudEnv` configures the Cloud. */
const inCloud = <A, E, R>(body: Effect.Effect<A, E, R>, env: Record<string, string> = { PLOYZ_AGENT_STUB: "1" }, cloudEnv: Record<string, string> = {}) => Effect.gen(function* () {
  const config = ConfigProvider.layer(ConfigProvider.fromEnv({ env }));
  return yield* body.pipe(Effect.provide(yield* storeTestCloudWith(Layer.merge(AuthLive, config), { env: cloudEnv })));
});

it.live("the sidebar answers a signed-in member in their active Organization", () =>
  inCloud(Effect.gen(function* () {
    const ada = yield* signUp("ada");
    expect(yield* chat(ada.caller.organization.slug, sidebar(ada.cookie), "thread-ada")).toBe(200);
  })));

it.live("the sidebar answers only the dashboard's own pages, never a page on another site holding the cookie", () =>
  inCloud(Effect.gen(function* () {
    const ada = yield* signUp("ada");
    const slug = ada.caller.organization.slug;
    expect(yield* chat(slug, { cookie: ada.cookie, "sec-fetch-site": "cross-site" }, "thread-evil")).toBe(403);
    expect(yield* chat(slug, { cookie: ada.cookie, "sec-fetch-site": "same-site" }, "thread-evil")).toBe(403);
    expect(yield* chat(slug, { cookie: ada.cookie, origin: "https://evil.example" }, "thread-evil")).toBe(403);
    expect(yield* chat(slug, { cookie: ada.cookie }, "thread-evil")).toBe(403);
    const persistence = yield* agentPersistence({ organizationId: ada.caller.organization.id, userId: ada.caller.userId });
    expect(yield* Effect.promise(() => persistence.stores.messages.loadThread("thread-evil"))).toEqual([]);
    expect(yield* chat(slug, { cookie: ada.cookie, origin }, "thread-ada")).toBe(200);
    expect(yield* chat(slug, sidebar(ada.cookie), "thread-ada")).toBe(200);
  })));

it.live("the sidebar answers a page on another origin sign-in trusts, from a browser that sends no Sec-Fetch-Site", () =>
  inCloud(Effect.gen(function* () {
    const ada = yield* signUp("ada");
    const slug = ada.caller.organization.slug;
    expect(yield* chat(slug, { cookie: ada.cookie, origin: "https://internal-cloud.example.com" }, "thread-ada")).toBe(200);
    expect(yield* chat(slug, { cookie: ada.cookie, origin: "https://evil.example" }, "thread-evil")).toBe(403);
  }), undefined, { BETTER_AUTH_TRUSTED_ORIGINS: "https://internal-cloud.example.com" }));

it.live("an Organization Token cannot drive the sidebar, even in its own Organization", () =>
  inCloud(Effect.gen(function* () {
    const ada = yield* signUp("ada");
    const secret = `ployz_${crypto.randomUUID()}`;
    yield* createOrganizationToken(ada.caller, { name: "ci", expiresInDays: 1, kind: "cli", secretHash: hashOrganizationTokenSecret(secret) });
    expect(yield* chat(ada.caller.organization.slug, { authorization: `Bearer ${secret}`, "sec-fetch-site": "same-origin" }, "thread-ci")).toBe(401);
  })));

it.live("a member's sidebar answers in whichever of their Organizations the URL names", () =>
  inCloud(Effect.gen(function* () {
    const ada = yield* signUp("ada");
    const bo = yield* signUp("bo");
    expect(yield* chat(bo.caller.organization.slug, sidebar(ada.cookie), "thread-ada")).toBe(404);
    const { drizzle } = yield* Database;
    yield* drizzle.insert(member).values({ userId: ada.caller.userId, organizationId: bo.caller.organization.id });
    expect(yield* chat(bo.caller.organization.slug, sidebar(ada.cookie), "thread-ada")).toBe(200);
  })));

it.live("a member cannot post into another member's thread, and that thread stays as it was", () =>
  inCloud(Effect.gen(function* () {
    const ada = yield* signUp("ada");
    const bo = yield* signUp("bo");
    const { drizzle } = yield* Database;
    yield* drizzle.insert(member).values({ userId: ada.caller.userId, organizationId: bo.caller.organization.id });
    expect(yield* chat(bo.caller.organization.slug, sidebar(bo.cookie), "thread-bo")).toBe(200);
    const persistence = yield* agentPersistence({ organizationId: bo.caller.organization.id, userId: bo.caller.userId });
    const before = yield* Effect.promise(() => persistence.stores.messages.loadThread("thread-bo"));
    expect(yield* chat(ada.caller.organization.slug, sidebar(ada.cookie), "thread-bo")).toBe(403);
    expect(yield* Effect.promise(() => persistence.stores.messages.loadThread("thread-bo"))).toEqual(before);
  })));

it.live("a Cloud without an Anthropic key answers that the agent isn't set up", () =>
  inCloud(Effect.gen(function* () {
    const ada = yield* signUp("ada");
    const answered = yield* reply(ada.caller.organization.slug, sidebar(ada.cookie), "thread-ada");
    expect(answered.status).toBe(200);
    expect(answered.body).toContain("The Ployz agent is not set up on this Cloud yet: it needs an Anthropic API key.");
  }), {}));

it.live("the page the sidebar forwards opens the member's stored message", () =>
  inCloud(Effect.gen(function* () {
    const ada = yield* signUp("ada");
    const page = { page: "architecture", project: "web", environment: "production", service: "api" };
    expect((yield* reply(ada.caller.organization.slug, sidebar(ada.cookie), "thread-ada", { page })).status).toBe(200);
    const persistence = yield* agentPersistence({ organizationId: ada.caller.organization.id, userId: ada.caller.userId });
    const [asked] = yield* Effect.promise(() => persistence.stores.messages.loadThread("thread-ada"));
    expect(asked?.content).toEqual([
      { type: "text", content: '<dashboard-page page="architecture" project="web" environment="production" service="api"/>' },
      { type: "text", content: "hello" },
    ]);
  })));
