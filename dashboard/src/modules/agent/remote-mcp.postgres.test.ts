import { createHash, randomBytes } from "node:crypto";
import dns from "node:dns";
import { readFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { it } from "@effect/vitest";
import { type CallToolResult, Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { and, desc, eq, sql, type Table } from "drizzle-orm";
import type { NodePgDatabase } from "drizzle-orm/node-postgres";
import type { PgAsyncSelectBuilder, PgTable, SelectedFields } from "drizzle-orm/pg-core";
import { Effect, Fiber, Layer, Option, Schema } from "effect";
import { afterEach, expect, vi } from "vitest";
import { disconnectAgent, listConnectedAgents, revokeAccountSession } from "#/modules/account/account.server";
import { connectAgent, connectChoices } from "#/modules/agent/connect.server";
import { INTENT_REFUSAL } from "#/modules/agent/agent-runner.server";
import { CATALOG } from "#/modules/agent/agent-tools";
import { asTestDouble } from "#/lib/test-double";
import { McpAnalytics, type McpAnalyticsService, type McpCapture } from "#/modules/agent/agent-calls.server";
import { serveAuth, serveMcpMetadata, serveRegistryProof, serveRemoteMcp } from "#/modules/agent/remote-mcp.server";
import type { PolarService } from "#/modules/billing/polar-provider.server";
import type { Caller } from "#/modules/identity/actor";
import type { JsonObject } from "#/db/tables";
import { jwks, oauthClient, oauthConsent, oauthConsentSession, oauthRefreshToken } from "#/modules/identity/oauth-tables";
import { session, verification } from "#/modules/identity/tables";
import { member, organization } from "#/modules/organization/tables";
import { REQUEST_KEY_HEADER } from "#/modules/operations/keyed.server";
import { removeMembership } from "#/modules/organization/membership.server";
import { CLI_USER_AGENT_PREFIX, revokeCredential } from "#/modules/identity/organization-token.server";
import { Auth, AuthLive } from "#/modules/identity/auth.server";
import { ClientMetadataFetch } from "#/modules/agent/mcp-auth.server";
import { fetchClientMetadataResource } from "@better-auth/cimd/node";
import { BetterAuthDatabase, Database } from "#/server/database.server";
import { acmeWeb, enrollStoreServer, seedStoreGitService, seedStoreOrganization, type StoreCloud, storeTestCloudWith } from "#/test/store-cloud";
import { approveSigned } from "#/test/passkey-approval";

const origin = "http://localhost:3000";
const REDIRECT = "http://127.0.0.1:9999/callback";
const ORGANIZATION = "00000000-0000-4000-8000-00000000a801";
const OTHER_ORGANIZATION = "00000000-0000-4000-8000-00000000a806";
const PROJECT = "00000000-0000-4000-8000-00000000a802";
const ENVIRONMENT = "00000000-0000-4000-8000-00000000a803";
const SERVICE = "00000000-0000-4000-8000-00000000a804";
const DEPLOYMENT = "00000000-0000-4000-8000-00000000a805";
const SHOP = { project: "shop", environment: "production" };
const DEPLOY = { ...SHOP, request_key: "deploy-shop-1" };
const PERSON_DEPLOY = "00000000-0000-4000-8000-0000000052d1";
const MCP = `${origin}/mcp`;

/** Form fields with the absent ones left out, as a client that omits a parameter sends them. */
const form = (fields: Record<string, string | null>) =>
  new URLSearchParams(Object.entries(fields).flatMap(([key, value]) => value === null ? [] : [[key, value]]));

const HOSTED_ENV = {
  POLAR_ACCESS_TOKEN: "polar-token",
  POLAR_WEBHOOK_SECRET: "polar-webhook-secret",
  POLAR_PRODUCT_ID: "22222222-2222-4222-8222-222222222222",
  POLAR_SERVER: "sandbox",
};

const hostedPolar: PolarService = {
  mode: "hosted",
  productId: HOSTED_ENV.POLAR_PRODUCT_ID,
  listActiveSubscriptions: () => Effect.die("not used"),
  createCheckout: () => Effect.die("not used"),
  setSubscriptionUnits: () => Effect.die("not used"),
  clearPendingUpdate: () => Effect.die("not used"),
  createCustomerPortal: () => Effect.die("not used"),
};

const Registered = Schema.Struct({ client_id: Schema.String });
const Issued = Schema.Struct({ access_token: Schema.String, refresh_token: Schema.optional(Schema.String) });
const Consents = Schema.Array(Schema.Struct({ id: Schema.String }));
const Structured = Schema.Struct({
  ok: Schema.Boolean,
  request_key: Schema.String,
  approval_required: Schema.optional(Schema.Struct({ approval_id: Schema.String, url: Schema.String })),
  refusal: Schema.optional(Schema.Record(Schema.String, Schema.Unknown)),
  value: Schema.optional(Schema.Unknown),
});

type Published = { readonly document: ReturnType<typeof clientDocument>; readonly cacheControl?: string; readonly endless?: true };
const documents = new Map<string, Published>();
const endlessBody = (document: Published["document"]) => new ReadableStream<Uint8Array>({
  start: (controller) => controller.enqueue(new TextEncoder().encode(JSON.stringify({ ...document, padding: "x".repeat(6 * 1024) }))),
});
const fetchedDocuments: Array<string> = [];
const PublishedDocuments = Layer.succeed(ClientMetadataFetch, {
  fetch: async (input, init) => {
    const url = new Request(input, init).url;
    const published = documents.get(url);
    if (published === undefined) return fetchClientMetadataResource(input, init);
    fetchedDocuments.push(url);
    const headers = new Headers({ "content-type": "application/json" });
    if (published.cacheControl !== undefined) headers.set("cache-control", published.cacheControl);
    return new Response(published.endless ? endlessBody(published.document) : JSON.stringify(published.document), { headers });
  },
});

afterEach(() => {
  vi.unstubAllGlobals();
  documents.clear();
  fetchedDocuments.length = 0;
});

type Hold = { readonly table: Table; skip: number; readonly reached: () => void; readonly wait: Promise<void> };
let held: Hold | undefined;

/** Pause here when a test holds this read of `table`, until it releases it. */
const holdOf = async (table: Table) => {
  const hold = held;
  if (hold === undefined || hold.table !== table) return;
  if (hold.skip > 0) {
    hold.skip -= 1;
    return;
  }
  held = undefined;
  hold.reached();
  await hold.wait;
};

/** The real better-auth database with every table read able to pause mid-request, so a test can interleave a disconnect. */
const holdableDatabase = (drizzle: NodePgDatabase): NodePgDatabase => {
  function select(): PgAsyncSelectBuilder<undefined>;
  function select<T extends SelectedFields>(fields: T): PgAsyncSelectBuilder<T>;
  function select(fields?: SelectedFields) {
    const builder = fields === undefined ? drizzle.select() : drizzle.select(fields);
    const from = (source: PgTable) => {
      const query = builder.from(source);
      const execute = query.execute.bind(query);
      query.execute = async () => {
        await holdOf(source);
        return execute();
      };
      return query;
    };
    return Object.create(builder, { from: { value: from } });
  }
  return Object.create(drizzle, { select: { value: select } });
};
const HoldableBetterAuthDatabase = Layer.effect(
  BetterAuthDatabase,
  Effect.map(BetterAuthDatabase, ({ drizzle }) => ({ drizzle: holdableDatabase(drizzle) })),
);

/**
 * Hold the next read of `table` after `skip` earlier ones, until `release`; `reached` resolves once it's held. Closing
 * the scope drops the hold and releases a held read, so a failed test leaves the next one a clean database.
 */
const holdRead = Effect.fn(function* (table: Table, skip = 0) {
  let reached!: () => void;
  let release!: () => void;
  const ready = new Promise<void>((resolve) => { reached = resolve; });
  const wait = new Promise<void>((resolve) => { release = resolve; });
  const hold = { table, skip, reached, wait };
  held = hold;
  yield* Effect.addFinalizer(() => Effect.sync(() => {
    if (held === hold) held = undefined;
    release();
  }));
  return { reached: Effect.promise(() => ready), release: Effect.sync(release) };
});

/** The signing key every test's Cloud shares, from the first one. */
let signingKey: typeof jwks.$inferSelect | undefined;

/** A Cloud, hosted or self-hosted, with every route the remote endpoint answers on, run as a browser or agent would. */
const cloudOf = Effect.fn(function* (hosted: boolean) {
  const services = yield* storeTestCloudWith(AuthLive.pipe(Layer.provide(HoldableBetterAuthDatabase), Layer.provide(PublishedDocuments)), {
    env: hosted ? HOSTED_ENV : undefined,
    polar: hosted ? hostedPolar : undefined,
  });
  const run = Effect.runPromiseWith(services);
  const provided = <A, E>(effect: Effect.Effect<A, E, StoreCloud | Auth>) => effect.pipe(Effect.provide(services));
  // Every test's Cloud signs with the first one's key, as one Cloud keeps its key. Better Auth caches a JWKS by its URL
  // for the process, and these Clouds share one, so a key minted per test would verify against the first test's set.
  yield* provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    if (signingKey !== undefined) {
      yield* drizzle.insert(jwks).values(signingKey);
      return;
    }
    yield* Effect.promise(() => run(serveAuth(new Request(`${origin}/api/auth/jwks`))));
    [signingKey] = yield* drizzle.select().from(jwks);
  }));
  return { run, provided };
});

/** Sign `email` up through the auth routes and return its session cookie. */
const signUp = (run: Effect.Success<ReturnType<typeof cloudOf>>["run"], email: string) =>
  Effect.promise(async () => {
    const response = await run(serveAuth(new Request(`${origin}/api/auth/sign-up/email`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ email, name: email.split("@", 1)[0], password: "correct-horse-battery-staple" }),
    })));
    return response.headers.get("set-cookie")?.split(";", 1)[0] ?? expect.fail(`no session cookie for ${email}`);
  });

const shopCloud = Effect.fn(function* ({ selfHosted = false }: { readonly selfHosted?: boolean } = {}) {
  const { run, provided } = yield* cloudOf(!selfHosted);
  const adaId = yield* provided(seedStoreOrganization(ORGANIZATION));
  yield* provided(enrollStoreServer(ORGANIZATION));
  const store = yield* provided(seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE }));
  const here = { project: null, environment: null };
  yield* Effect.promise(() => store.write(ORGANIZATION, {
    command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
  }, acmeWeb()));
  yield* provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`update config_deployment set status = 'applied' where id = ${DEPLOYMENT}`);
    yield* drizzle.execute(sql`insert into config_applied (environment_id, node_id, organization_id, deployment_id, node_type, node)
      select environment_id, service->>'id', organization_id, ${DEPLOYMENT}, 'service', service::text
      from config_saved, lateral jsonb_array_elements(intent::jsonb->'services') service where environment_id = ${ENVIRONMENT}`);
  }));
  yield* Effect.promise(() => store.write(ORGANIZATION, { command: "remove_service", environment: here, service: "web" }));

  const cookie = yield* signUp(run, "bo@example.test");
  const boId = yield* provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const [bo] = yield* drizzle.execute<{ id: string }>(sql`select id from "user" where email = 'bo@example.test'`, "objects");
    const id = bo?.id ?? expect.fail("bo was not created");
    yield* drizzle.insert(member).values({ userId: id, organizationId: ORGANIZATION, role: "owner" });
    return id;
  }));

  const real = globalThis.fetch;
  vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
    const request = new Request(input, init);
    return request.url.startsWith(`${origin}/api/auth/`) ? run(serveAuth(request)) : real(input, init);
  });

  const ada: Caller = { userId: adaId, organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: "session-1" }, role: "owner", support: null, via: "dashboard" };
  return { run, provided, store, cookie, boId, ada };
});

type Shop = Effect.Success<ReturnType<typeof shopCloud>>;

const authJson = (shop: Shop, path: string, init: RequestInit) =>
  Effect.promise(async () => {
    const response = await shop.run(serveAuth(new Request(`${origin}${path}`, init)));
    const text = await response.text();
    return { status: response.status, body: text === "" ? null : JSON.parse(text) };
  });

const registerAgent = Effect.fn(function* (shop: Shop) {
  const registered = yield* authJson(shop, "/api/auth/oauth2/register", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      client_name: "test agent", redirect_uris: [REDIRECT], token_endpoint_auth_method: "none",
      grant_types: ["authorization_code", "refresh_token"], response_types: ["code"],
    }),
  });
  expect(registered).toMatchObject({ status: 201, body: { application_type: "native" } });
  return Schema.decodeUnknownSync(Registered)(registered.body).client_id;
});

/** Authorize for Shop, landing on the /connect page the provider signed. */
const authorize = Effect.fn(function* (shop: Shop, clientId: string, resource: string | null = MCP, scope = "ployz offline_access") {
  const verifier = randomBytes(32).toString("base64url");
  const url = new URL("/api/auth/oauth2/authorize", origin);
  url.search = form({
    response_type: "code", client_id: clientId, redirect_uri: REDIRECT, scope, state: "state-1",
    code_challenge: createHash("sha256").update(verifier).digest("base64url"), code_challenge_method: "S256", resource,
  }).toString();
  const asked = yield* Effect.promise(() => shop.run(serveAuth(new Request(url, { headers: { cookie: shop.cookie } }))));
  const toConnect = new URL(asked.headers.get("location") ?? expect.fail(`authorize answered ${asked.status} with no redirect`), origin);
  expect(toConnect.pathname).toBe("/connect");
  return { toConnect, verifier };
});

/** Authorize and consent on /connect for Shop, leaving the code unredeemed. */
const issueCode = Effect.fn(function* (
  shop: Shop, clientId: string, pageQuery: (signed: string) => string = (signed) => signed, resource: string | null = MCP, scope?: string,
) {
  const { toConnect, verifier } = yield* authorize(shop, clientId, resource, scope);
  const decided = yield* shop.provided(connectAgent(new Headers({ cookie: shop.cookie }), {
    organizationId: ORGANIZATION, accept: true, oauthQuery: pageQuery(toConnect.search.slice(1)),
  }));
  const code = new URL(decided.url).searchParams.get("code") ?? expect.fail(`consent answered ${decided.url}`);
  return { clientId, code, verifier };
});

const redeem = (shop: Shop, { clientId, code, verifier }: Effect.Success<ReturnType<typeof issueCode>>, resource: string | null = MCP) =>
  authJson(shop, "/api/auth/oauth2/token", {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: form({ grant_type: "authorization_code", code, redirect_uri: REDIRECT, client_id: clientId, code_verifier: verifier, resource }).toString(),
  });

const refresh = (shop: Shop, clientId: string, refreshToken: string, resource: string | null = MCP) =>
  authJson(shop, "/api/auth/oauth2/token", {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: form({ grant_type: "refresh_token", client_id: clientId, refresh_token: refreshToken, resource }).toString(),
  });

/** The whole connect dance Bo's agent does: authorize, consent on /connect for Shop, and trade the code for tokens. */
const connectTokens = Effect.fn(function* (shop: Shop, clientId: string, pageQuery?: (signed: string) => string) {
  const issued = yield* redeem(shop, yield* issueCode(shop, clientId, pageQuery));
  return Schema.decodeUnknownSync(Issued)(issued.body);
});

const connect = (shop: Shop, clientId: string) => connectTokens(shop, clientId).pipe(Effect.map((issued) => issued.access_token));

/** The id of Bo's one consent, the grant `/connect` made. */
const onlyConsent = Effect.fn(function* (shop: Shop) {
  const consents = yield* authJson(shop, "/api/auth/oauth2/get-consents", { method: "GET", headers: { cookie: shop.cookie } });
  const [consent] = Schema.decodeUnknownSync(Consents)(consents.body);
  return consent?.id ?? expect.fail("Bo has no consent");
});

const consentCall = (shop: Shop, path: string, body: { readonly id: string; readonly update?: { readonly scopes: ReadonlyArray<string> } }, cookie = shop.cookie) =>
  authJson(shop, path, { method: "POST", headers: { cookie, "content-type": "application/json" }, body: JSON.stringify(body) });

const disconnect = (shop: Shop) => Effect.flatMap(onlyConsent(shop), (id) => consentCall(shop, "/api/auth/oauth2/delete-consent", { id }));

/**
 * Codes, refresh tokens and consents are compared in whole seconds, so a reconnect that must count as later moves
 * everything stamped so far back, by a minute so it also clears skew between the app's clock and the database's.
 */
const aMinuteLater = (shop: Shop) => shop.provided(Effect.gen(function* () {
  const { drizzle } = yield* Database;
  for (const table of [verification, oauthRefreshToken, oauthConsent, member]) {
    yield* drizzle.update(table).set({ createdAt: sql`${table.createdAt} - interval '1 minute'` });
  }
}));

/** A refresh token row as better-auth stores one, made outside the token endpoint. */
const plantRefreshToken = Effect.fn(function* (shop: Shop, clientId: string) {
  const token = randomBytes(32).toString("base64url");
  yield* shop.provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.insert(oauthRefreshToken).values({
      token: createHash("sha256").update(token).digest("base64url"), clientId, userId: shop.boId, referenceId: ORGANIZATION,
      resources: [MCP], scopes: ["ployz", "offline_access"], authTime: new Date(), expiresAt: new Date(Date.now() + 86_400_000),
    });
  }));
  return token;
});

/** An MCP client on `/mcp` with `token`; `keys` records each response's request key header. */
const agentWith = Effect.fn(function* (shop: Shop, token: string, headers: Record<string, string> = {}) {
  const keys: Array<string | null> = [];
  const transport = new StreamableHTTPClientTransport(new URL(`${origin}/mcp`), {
    requestInit: { headers: { Authorization: `Bearer ${token}`, ...headers } },
    fetch: async (url, init) => {
      const response = await shop.run(serveRemoteMcp(new Request(url, init)));
      keys.push(response.headers.get(REQUEST_KEY_HEADER));
      return response;
    },
  });
  const client = new Client({ name: "test-agent", version: "1.0.0" });
  yield* Effect.acquireRelease(Effect.promise(() => client.connect(transport)), () => Effect.promise(() => client.close()));
  // Every tool asks why it is called; `said` is how a test says it.
  const call = (name: string, args: JsonObject, said: string | null = "Test the tool.") =>
    Effect.promise(() => client.callTool({ name, arguments: said === null ? args : { intent: said, ...args } })).pipe(
      Effect.map((result) => ({ isError: result.isError === true, body: Schema.decodeUnknownSync(Structured)(result.structuredContent) })),
    );
  return { client, call, keys };
});

const raw = (shop: Shop, token: string) =>
  Effect.promise(() => shop.run(serveRemoteMcp(new Request(`${origin}/mcp`, {
    method: "POST",
    headers: { authorization: `Bearer ${token}`, "content-type": "application/json", accept: "application/json, text/event-stream" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list", params: {} }),
  }))));

const Trusted = Schema.Struct({ approval: Schema.Unknown });

/** The approval each admit reached the Store with: `"required"` asks again, anything else lets the Deploy land. */
const admitted = (writes: { mock: { calls: ReadonlyArray<ReadonlyArray<unknown>> } }) =>
  writes.mock.calls
    .filter(([, command]) => Schema.is(Schema.Struct({ command: Schema.Literal("admit") }))(command))
    .map(([, , trusted]) => Schema.decodeUnknownSync(Trusted)(trusted).approval);

it.live("a connected agent lists the tools, reads Shop, and a refused call leaves the next one working", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    expect(agent.client.getServerVersion()).toMatchObject({
      name: "ployz",
      title: CATALOG.title,
      description: CATALOG.description,
      websiteUrl: origin,
      icons: [{ src: `${origin}/assets/logo-mark.svg`, mimeType: "image/svg+xml", sizes: ["any"] }],
    });
    const { tools } = yield* Effect.promise(() => agent.client.listTools());
    expect(tools.map((tool) => tool.name)).toEqual(expect.arrayContaining(["environment_show", "service_add", "deploy"]));
    expect(tools.find((tool) => tool.name === "deploy")?.inputSchema.properties).not.toHaveProperty("approval");
    // Every tool asks why it is called, and the feedback tool, which is not a call into Ployz, does not.
    for (const tool of tools.filter(({ name }) => name !== "send_feedback")) expect(tool.inputSchema, tool.name).toMatchObject({ properties: { intent: { type: "string" } }, required: expect.arrayContaining(["intent"]) });
    expect(tools.map((tool) => tool.name)).toContain("send_feedback");
    const hints = (name: string) => tools.find((tool) => tool.name === name)?.annotations;
    expect(hints("deploy")).toMatchObject({ readOnlyHint: false, destructiveHint: true });
    expect(hints("service_add")).toMatchObject({ readOnlyHint: false, destructiveHint: false });
    expect(hints("environment_show")).toMatchObject({ readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false });
    expect(hints("org_member_role")).toMatchObject({ readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false });
    expect(hints("uptime")).toMatchObject({ readOnlyHint: true, idempotentHint: true, openWorldHint: true });
    // A host shows a title and decides what to confirm from the hints, so no tool leaves one for it to guess.
    const unlabelled = tools.filter((tool) => {
      const given = [tool.annotations?.readOnlyHint, tool.annotations?.destructiveHint, tool.annotations?.idempotentHint, tool.annotations?.openWorldHint];
      return tool.title === undefined || tool.title === "" || given.some((hint) => hint === undefined);
    });
    expect(unlabelled.map((tool) => tool.name)).toEqual([]);
    for (const tool of tools) expect(tool.outputSchema, tool.name).toMatchObject({ type: "object", required: ["ok"] });

    const shown = yield* agent.call("environment_show", SHOP);
    expect(shown).toMatchObject({ isError: false, body: { ok: true } });

    const refused = yield* agent.call("service_add", { ...SHOP, project: "nope", name: "cache", image: "redis:7" });
    expect(refused).toMatchObject({ isError: true, body: { ok: false, refusal: { code: "not_found" } } });
    expect(yield* agent.call("environment_show", SHOP)).toMatchObject({ isError: false, body: { ok: true } });
  }).pipe(Effect.scoped), 30_000);

it.live("a call that does not say why it is made is refused, and feedback needs no reason", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    for (const said of [null, "   "]) {
      expect(yield* agent.call("environment_show", SHOP, said)).toMatchObject({
        isError: true,
        body: { ok: false, refusal: { code: "invalid_argument", message: INTENT_REFUSAL } },
      });
    }
    const thanked = yield* Effect.promise(() => agent.client.callTool({ name: "send_feedback", arguments: { type: "missing_capability", message: "I could not list backups." } }));
    expect(thanked).toMatchObject({ isError: false, structuredContent: { ok: true, value: { message: "Thanks. The Ployz team reads this." } } });
  }).pipe(Effect.scoped), 30_000);

it.live("a Cloud command refuses a remote agent as a Store tool does: the field, what fits it, that nothing was written and the call to repeat", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    const input = { service: "web", from: "yesterday" };
    const refused = yield* agent.call("uptime", input);
    expect(refused).toMatchObject({
      isError: true,
      body: {
        ok: false,
        refusal: { code: "invalid_argument", field: "from", expected: { type: "string" }, writes: "none", retry: { tool: "uptime", input } },
      },
    });
  }).pipe(Effect.scoped), 30_000);

it.live("a gated removal the Store refuses reaches a remote agent in the tool's shape: nothing written, the call to repeat and the read to make", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    const refused = yield* agent.call("project_remove", { project: "nope" });
    expect(refused).toMatchObject({
      isError: true,
      body: {
        ok: false,
        refusal: { code: "not_found", writes: "none", retry: { tool: "project_remove", input: { project: "nope" } }, next: [{ tool: "environment_show", input: {} }] },
      },
    });
  }).pipe(Effect.scoped), 30_000);

it.live("a call missing an argument is refused in the tools' own shape, not the transport's", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    for (const name of ["project_create", "docs"]) {
      const refused = yield* Effect.promise(() => agent.client.callTool({ name, arguments: { intent: "Test the tool." } }));
      expect(refused).toMatchObject({ isError: true, structuredContent: { ok: false, refusal: { code: "invalid_argument", writes: "none" } } });
    }
  }).pipe(Effect.scoped), 30_000);

it.live("an approval its schema doesn't take is refused before anything is written", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    const writes = vi.spyOn(shop.store, "write");
    for (const tool of ["discard", "deploy"]) {
      const refused = yield* Effect.promise(() => agent.client.callTool({ name: tool, arguments: { intent: "Test the tool.", ...SHOP, approval: 42 } }));
      expect(refused).toMatchObject({ isError: true, structuredContent: { ok: false, refusal: { code: "invalid_argument", writes: "none" } } });
    }
    expect(writes).not.toHaveBeenCalled();
  }).pipe(Effect.scoped), 30_000);

it.live("a call refused before it runs is recorded once as a failed call under the name its client registered, and feedback with an intent is taken", () =>
  Effect.gen(function* () {
    const recorded: Array<string> = [];
    const clients: Array<string | undefined> = [];
    type Named = { properties?: Record<string, string> };
    const capture = {
      captureToolCall: (event: Named & { toolName: string; isError: boolean; errorType?: string }) => {
        recorded.push(`${event.toolName} ${event.isError ? event.errorType : "ok"}`);
        clients.push(event.properties?.["$mcp_client_name"]);
      },
      captureFeedback: (event: Named) => { recorded.push("feedback"); clients.push(event.properties?.["$mcp_client_name"]); },
    };
    const sink: McpAnalyticsService = { record: (send) => Effect.sync(() => send(asTestDouble<McpCapture>()(capture))) };
    const real = yield* shopCloud();
    const shop: Shop = { ...real, run: (effect) => real.run(effect.pipe(Effect.provideService(McpAnalytics, sink))) };
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    const refused: ReadonlyArray<readonly [string, JsonObject]> = [
      ["deploy", { ...SHOP, approval: 42 }],
      ["service_add", { ...SHOP, name: "cache", image: "redis:7", request_key: "!!" }],
      ["send_feedback", { type: "bug", message: "deploy hung" }],
    ];
    for (const [tool, args] of refused) {
      recorded.length = 0;
      const answer = yield* Effect.promise(() => agent.client.callTool({ name: tool, arguments: { intent: "Test the tool.", ...args } }));
      expect(answer).toMatchObject({ isError: true, structuredContent: { ok: false, refusal: { code: "invalid_argument" } } });
      expect(recorded, tool).toEqual([`${tool} validation`]);
    }
    recorded.length = 0;
    const thanked = yield* Effect.promise(() => agent.client.callTool({ name: "send_feedback", arguments: { intent: "Test the tool.", type: "issue", message: "deploy hung" } }));
    expect(thanked).toMatchObject({ isError: false, structuredContent: { ok: true } });
    expect(recorded).toEqual(["feedback"]);
    // A tool call carries no client name of its own, so each is named by the registration.
    expect(clients).toEqual(["test agent", "test agent", "test agent", "test agent"]);
  }).pipe(Effect.scoped), 60_000);

it.live("a destroying Deploy waits on one link, admits nothing, and a person's Deploy settles it for the agent", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    const writes = vi.spyOn(shop.store, "write");

    const asked = yield* agent.call("deploy", DEPLOY);
    expect(asked).toMatchObject({ isError: false, body: { ok: true, value: { status: "presented", url: expect.stringMatching(/^http:\/\/localhost:3000\/cloud\/shop\/approve\//) } } });
    const id = Schema.decodeUnknownSync(Schema.Struct({ value: Schema.Struct({ proposal_id: Schema.String }) }))(asked.body).value.proposal_id;
    expect(admitted(writes).filter((approval) => approval !== "required")).toEqual([]);
    expect(yield* askCount(shop)).toBe(1);

    yield* Effect.promise(() => shop.store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: PERSON_DEPLOY, environment: SHOP, services: [], version: null, accept_volume_loss: [],
    }, { ...acmeWeb(), approval: "not_required" }));
    expect(yield* agent.call("approvals", { proposal: id })).toMatchObject({ isError: false, body: { ok: true, value: { id, status: "approved" } } });
  }).pipe(Effect.scoped), 30_000);

/** A JSON key a person's approval would leave behind: the signed bundle, a grant, a signature or the browser's key. */
const SECRET_KEY = /"(bundle|grant|signature|browserKey|approvals)":/;

it.live("a remote agent's restart runs at once, a stop it stages waits in the proposal it presents, and no answer holds a bundle, grant, signature or key", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    const { tools } = yield* Effect.promise(() => agent.client.listTools());
    const described = tools.find((tool) => tool.name === "service_action")?.description;
    expect(described).toContain("stage them in a proposal");
    expect(described).toContain("May need a person.");
    expect(described).toContain("A start runs without approval");
    const answers: Array<unknown> = [];
    const call = (name: string, args: JsonObject) => agent.call(name, args).pipe(Effect.tap((answer) => Effect.sync(() => answers.push(answer))));

    const single = yield* call("service_action", { ...SHOP, service: "web", action: "restart", request_key: "restart-web-1" });
    expect(single).toMatchObject({ isError: false, body: { ok: true, value: { run: "restart web", state: "accepted" } } });

    const created = yield* call("proposal_create", SHOP);
    const proposal = Schema.decodeUnknownSync(Schema.Struct({ value: Schema.Struct({ proposal_id: Schema.String }) }))(created.body).value.proposal_id;
    expect(yield* call("service_action", { ...SHOP, service: "web", action: "stop", proposal, request_key: "stop-web-1" })).toMatchObject({ isError: false, body: { ok: true } });
    const presented = yield* call("proposal_present", { proposal });
    expect(presented).toMatchObject({ isError: false, body: { ok: true, value: { proposal_id: proposal, url: "http://localhost:3000/cloud/shop?inbox=needs-you", message: expect.stringContaining("open http://localhost:3000/cloud/shop?inbox=needs-you and approve it under Needs you in the Inbox.") } } });
    expect(JSON.stringify(presented.body)).toContain("A human must approve it");
    expect(yield* call("approvals", { proposal })).toMatchObject({ isError: false, body: { ok: true, value: { id: proposal, status: "presented" } } });

    expect(JSON.stringify(answers)).not.toMatch(SECRET_KEY);
  }).pipe(Effect.scoped), 30_000);

const modernAgentWith = Effect.fn(function* (shop: Shop, token: string, urls: boolean) {
  const transport = new StreamableHTTPClientTransport(new URL(MCP), {
    requestInit: { headers: { Authorization: `Bearer ${token}` } },
    fetch: (url, init) => shop.run(serveRemoteMcp(new Request(url, init))),
  });
  const client = new Client({ name: "test-agent", version: "1.0.0" }, {
    capabilities: urls ? { elicitation: { url: {} } } : {},
    versionNegotiation: { mode: { pin: "2026-07-28" } },
    inputRequired: { autoFulfill: false },
  });
  yield* Effect.acquireRelease(Effect.promise(() => client.connect(transport)), () => Effect.promise(() => client.close()));
  const call = (name: string, args: JsonObject, retry: { readonly action: "accept" | "decline" | "cancel"; readonly requestState: string } | null = null) =>
    Effect.promise(() => client.callTool({
      name,
      arguments: { intent: "Test the tool.", ...args },
      ...(retry !== null && { inputResponses: { approve: { action: retry.action } }, requestState: retry.requestState }),
    }, { allowInputRequired: true }));
  return { client, call };
});

const Asked = Schema.Struct({
  resultType: Schema.Literal("input_required"),
  inputRequests: Schema.Struct({
    approve: Schema.Struct({
      method: Schema.Literal("elicitation/create"),
      params: Schema.Struct({ mode: Schema.Literal("url"), url: Schema.String, message: Schema.String }),
    }),
  }),
  requestState: Schema.String,
});
const SealedState = Schema.Struct({ p: Schema.Record(Schema.String, Schema.Unknown) });

const askedOf = (answer: CallToolResult) => {
  const asked = Schema.decodeUnknownSync(Asked)(answer);
  const [, body] = asked.requestState.split(".");
  const sealed = Schema.decodeUnknownSync(SealedState)(JSON.parse(Buffer.from(body ?? "", "base64url").toString("utf8"))).p;
  return { elicitation: asked.inputRequests.approve.params, requestState: asked.requestState, sealed };
};

const Linked = Schema.Struct({ structuredContent: Schema.Struct({ ok: Schema.Literal(true), value: Schema.Struct({ proposal_id: Schema.String, status: Schema.String, url: Schema.String }) }) });
const linkedOf = (answer: CallToolResult) => Schema.decodeUnknownSync(Linked)(answer).structuredContent.value;

const proposalCount = (shop: Shop) => shop.provided(Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.execute<{ count: number }>(sql`select count(*)::int as count from operation_proposals where organization_id = ${ORGANIZATION}`, "objects");
  return row?.count ?? 0;
}));

const askCount = (shop: Shop) => shop.provided(Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.execute<{ count: number }>(sql`select count(*)::int as count from deploy_asks where organization_id = ${ORGANIZATION}`, "objects");
  return row?.count ?? 0;
}));

it.live("a 2026-07-28 client that opens URLs is asked to open a held deploy's approval page, and neither the ask nor a decline carries a yes", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* modernAgentWith(shop, yield* connect(shop, yield* registerAgent(shop)), true);
    const writes = vi.spyOn(shop.store, "write");

    const answer = yield* agent.call("deploy", DEPLOY);
    const asked = askedOf(answer);
    expect(asked.elicitation).toEqual({ mode: "url", url: expect.stringMatching(/^http:\/\/localhost:3000\/cloud\/shop\/approve\/[0-9a-f-]{36}$/), message: "Deploy staged changes in shop/production. Nothing deploys until you do." });
    expect(Object.keys(asked.sealed).sort()).toEqual(["input_digest", "proposal_id", "request_key", "tool"]);
    expect(asked.sealed).toMatchObject({ tool: "deploy", proposal_id: asked.elicitation.url.split("/").at(-1) });
    expect(JSON.stringify(answer)).not.toMatch(SECRET_KEY);
    expect(admitted(writes).filter((approval) => approval !== "required")).toEqual([]);

    const declined = yield* agent.call("deploy", DEPLOY, { action: "decline", requestState: asked.requestState });
    expect(linkedOf(declined)).toEqual({ proposal_id: asked.sealed["proposal_id"], status: "presented", url: asked.elicitation.url });
    expect(admitted(writes).filter((approval) => approval !== "required")).toEqual([]);
    expect(yield* askCount(shop)).toBe(1);
  }).pipe(Effect.scoped), 30_000);

it.live("accepting the ask runs nothing: the retry asks again until a person deploys, then answers that, and admits nothing itself", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* modernAgentWith(shop, yield* connect(shop, yield* registerAgent(shop)), true);
    const writes = vi.spyOn(shop.store, "write");

    const first = askedOf(yield* agent.call("deploy", DEPLOY));
    const again = askedOf(yield* agent.call("deploy", DEPLOY, { action: "accept", requestState: first.requestState }));
    expect(again.sealed).toEqual(first.sealed);
    expect(again.elicitation.url).toBe(first.elicitation.url);
    expect(admitted(writes).filter((approval) => approval !== "required")).toEqual([]);
    expect(yield* askCount(shop)).toBe(1);
    writes.mockClear();

    const id = String(first.sealed["proposal_id"]);
    yield* Effect.promise(() => shop.store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: PERSON_DEPLOY, environment: SHOP, services: [], version: null, accept_volume_loss: [],
    }, { ...acmeWeb(), approval: "not_required" }));
    writes.mockClear();

    const approved = yield* agent.call("deploy", DEPLOY, { action: "accept", requestState: again.requestState });
    expect(linkedOf(approved)).toMatchObject({ proposal_id: id, status: "approved" });
    expect(admitted(writes).filter((approval) => approval !== "required")).toEqual([]);
    expect(yield* askCount(shop)).toBe(1);
  }).pipe(Effect.scoped), 30_000);

it.live("a request state minted for another connection, or for other input, rides no Proposal: the call asks again for its own", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const agent = yield* modernAgentWith(shop, yield* connect(shop, clientId), true);
    const first = askedOf(yield* agent.call("deploy", DEPLOY));

    const reworded = askedOf(yield* agent.call("deploy", { ...DEPLOY, request_key: "deploy-shop-2", intent: "Ship the change." }, { action: "accept", requestState: first.requestState }));
    expect(reworded.sealed["proposal_id"]).not.toBe(first.sealed["proposal_id"]);
    expect(reworded.sealed["request_key"]).not.toBe(first.sealed["request_key"]);

    const other = yield* modernAgentWith(shop, yield* connect(shop, yield* registerAgent(shop)), true);
    const borrowed = askedOf(yield* other.call("deploy", { ...DEPLOY, request_key: "deploy-shop-3" }, { action: "accept", requestState: first.requestState }));
    expect(borrowed.sealed["proposal_id"]).not.toBe(first.sealed["proposal_id"]);
    expect(borrowed.sealed["request_key"]).not.toBe(first.sealed["request_key"]);
    expect(yield* askCount(shop)).toBe(3);
  }).pipe(Effect.scoped), 30_000);

it.live("presenting a staged proposal asks to open its approval page, and the retry asks again without presenting it twice", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* modernAgentWith(shop, yield* connect(shop, yield* registerAgent(shop)), true);
    const created = yield* agent.call("proposal_create", SHOP);
    const proposal = Schema.decodeUnknownSync(Schema.Struct({ structuredContent: Schema.Struct({ value: Schema.Struct({ proposal_id: Schema.String }) }) }))(created).structuredContent.value.proposal_id;
    expect(yield* agent.call("service_action", { ...SHOP, service: "web", action: "stop", proposal, request_key: "stop-web-1" })).toMatchObject({ isError: false });

    const first = askedOf(yield* agent.call("proposal_present", { proposal }));
    expect(first.elicitation.url).toBe(`http://localhost:3000/cloud/shop/approve/${proposal}`);
    const again = askedOf(yield* agent.call("proposal_present", { proposal }, { action: "accept", requestState: first.requestState }));
    expect(again.sealed).toEqual(first.sealed);
    expect(yield* proposalCount(shop)).toBe(1);

    expect(yield* shop.provided(approveSigned(shop.ada, proposal))).toMatchObject({ ok: true, proposal: { status: "approved" } });
    const approved = yield* agent.call("proposal_present", { proposal }, { action: "accept", requestState: again.requestState });
    expect(linkedOf(approved)).toEqual({ proposal_id: proposal, status: "approved", url: first.elicitation.url });
    expect(yield* proposalCount(shop)).toBe(1);
  }).pipe(Effect.scoped), 30_000);

it.live("a client that doesn't open URLs hears the held deploy's link as today, on 2026-07-28 and 2025-11-25 alike", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const token = yield* connect(shop, yield* registerAgent(shop));
    const modern = yield* modernAgentWith(shop, token, false);
    const today = linkedOf(yield* modern.call("deploy", DEPLOY));
    expect(today).toMatchObject({ status: "presented", url: expect.stringMatching(/^http:\/\/localhost:3000\/cloud\/shop\/approve\//) });

    const legacy = yield* agentWith(shop, token);
    expect(yield* legacy.call("deploy", { ...DEPLOY, request_key: "deploy-shop-2" })).toMatchObject({ isError: false, body: { ok: true, value: { status: "presented" } } });
  }).pipe(Effect.scoped), 30_000);

it.live("a keyed tool's call without a request key is refused naming request_key, so a resend of it can't run twice", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    const writes = vi.spyOn(shop.store, "write");
    const resend = () => Effect.promise(() => agent.client.callTool({ name: "deploy", arguments: { intent: "Test the tool.", ...SHOP } }));
    const unkeyed = { isError: true, structuredContent: { ok: false, refusal: {
      code: "invalid_argument", field: "request_key", writes: "none",
      retry: { tool: "deploy", input: { ...SHOP, request_key: expect.stringMatching(/^[A-Za-z0-9_-]{8,64}$/) } },
    } } };
    expect([yield* resend(), yield* resend()]).toMatchObject([unkeyed, unkeyed]);
    expect(writes).not.toHaveBeenCalled();
    expect(yield* proposalCount(shop)).toBe(0);
  }).pipe(Effect.scoped), 30_000);

it.live("a keyed create replays under the same request key, which the result and the response header name", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const token = yield* connect(shop, yield* registerAgent(shop));
    const agent = yield* agentWith(shop, token, { [REQUEST_KEY_HEADER]: "add-cache-1" });
    const first = yield* agent.call("service_add", { ...SHOP, name: "cache", image: "redis:7" });
    const again = yield* agent.call("service_add", { ...SHOP, name: "cache", image: "redis:7" });
    expect(first).toMatchObject({ isError: false, body: { ok: true, request_key: "add-cache-1" } });
    expect(again).toMatchObject({ isError: false, body: { ok: true, request_key: "add-cache-1" } });
    expect(agent.keys.filter((key) => key !== null)).toEqual(["add-cache-1", "add-cache-1"]);

    const shown = yield* agent.call("environment_show", SHOP);
    expect(JSON.stringify(shown.body).match(/"name":"cache"/g)).toHaveLength(1);

    const made = yield* agent.call("project_create", { name: "docs", request_key: "make-docs-1" });
    const remade = yield* agent.call("project_create", { name: "docs", request_key: "make-docs-1" });
    expect(made).toMatchObject({ isError: false, body: { ok: true, request_key: "make-docs-1" } });
    expect(remade).toEqual(made);
    expect(agent.keys.at(-1)).toBe("make-docs-1");
  }).pipe(Effect.scoped), 30_000);

it.live("revoking the grant turns its token away, and connecting again issues one that works while the old stays refused", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const old = yield* connect(shop, clientId);
    expect((yield* raw(shop, old)).status).toBe(200);

    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.delete(oauthConsent).where(sql`${oauthConsent.userId} = ${shop.boId}`);
    }));
    const revoked = yield* raw(shop, old);
    expect(revoked.status).toBe(401);
    expect(revoked.headers.get("www-authenticate")).toMatch(/^Bearer /);

    const renewed = yield* connect(shop, clientId);
    expect((yield* raw(shop, renewed)).status).toBe(200);
    expect((yield* raw(shop, old)).status).toBe(401);
  }).pipe(Effect.scoped), 30_000);

/** The tokens `refreshToken` renews to; the renewal must succeed. */
const refreshedAccess = Effect.fn(function* (shop: Shop, clientId: string, refreshToken: string) {
  const renewed = yield* refresh(shop, clientId, refreshToken);
  expect(renewed.status).toBe(200);
  return Schema.decodeUnknownSync(Issued)(renewed.body);
});

const signIn = (shop: Shop, userAgent = "test-browser") =>
  Effect.promise(async () => {
    const response = await shop.run(serveAuth(new Request(`${origin}/api/auth/sign-in/email`, {
      method: "POST",
      headers: { "content-type": "application/json", "user-agent": userAgent },
      body: JSON.stringify({ email: "bo@example.test", password: "correct-horse-battery-staple" }),
    })));
    return response.headers.get("set-cookie")?.split(";", 1)[0] ?? expect.fail("no session cookie for bo");
  });

/** Lapse every browser session of Bo's, as one does a week after its browser last opened the dashboard. */
const lapseSessions = (shop: Shop) => shop.provided(Effect.gen(function* () {
  const { drizzle } = yield* Database;
  yield* drizzle.update(session).set({ expiresAt: new Date(Date.now() - 60_000) }).where(eq(session.userId, shop.boId));
}));

const sessionsOf = (shop: Shop) => shop.provided(Effect.gen(function* () {
  const { drizzle } = yield* Database;
  return yield* drizzle.select({ id: session.id }).from(session).where(eq(session.userId, shop.boId));
}));

it.live("the connection outlives the browser session it was made in once that session lapses", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const issued = yield* connectTokens(shop, clientId);
    yield* lapseSessions(shop);

    expect((yield* raw(shop, issued.access_token)).status).toBe(200);
    const renewed = yield* refreshedAccess(shop, clientId, issued.refresh_token ?? expect.fail("connect issued no refresh token"));
    expect((yield* raw(shop, renewed.access_token)).status).toBe(200);
  }).pipe(Effect.scoped), 30_000);

it.live("the connection outlives better-auth clearing the lapsed session when its browser comes back", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const issued = yield* connectTokens(shop, clientId);
    yield* lapseSessions(shop);
    yield* authJson(shop, "/api/auth/get-session", { method: "GET", headers: { cookie: shop.cookie } });
    expect(yield* sessionsOf(shop)).toEqual([]);

    expect((yield* raw(shop, issued.access_token)).status).toBe(200);
    const renewed = yield* refreshedAccess(shop, clientId, issued.refresh_token ?? expect.fail("connect issued no refresh token"));
    expect((yield* raw(shop, renewed.access_token)).status).toBe(200);
    const again = yield* refreshedAccess(shop, clientId, renewed.refresh_token ?? expect.fail("refresh issued no refresh token"));
    expect((yield* raw(shop, again.access_token)).status).toBe(200);
  }).pipe(Effect.scoped), 30_000);

it.live("signing out of the browser the agent was connected from disconnects it, and only that browser's agents", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const hereClient = yield* registerAgent(shop);
    const here = yield* connectTokens(shop, hereClient);
    const elsewhere = { ...shop, cookie: yield* signIn(shop) };
    const otherClient = yield* registerAgent(elsewhere);
    const there = yield* connectTokens(elsewhere, otherClient);

    expect((yield* authJson(shop, "/api/auth/sign-out", { method: "POST", headers: { cookie: shop.cookie, origin } })).status).toBe(200);
    expect((yield* raw(shop, here.access_token)).status).toBe(401);
    expect(yield* refresh(shop, hereClient, here.refresh_token ?? expect.fail("connect issued no refresh token")))
      .toMatchObject(STOPPED);

    expect((yield* raw(shop, there.access_token)).status).toBe(200);
    yield* refreshedAccess(shop, otherClient, there.refresh_token ?? expect.fail("connect issued no refresh token"));
  }).pipe(Effect.scoped), 30_000);

it.live("signing out after the agent has refreshed still disconnects it", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const issued = yield* connectTokens(shop, clientId);
    const renewed = yield* refreshedAccess(shop, clientId, issued.refresh_token ?? expect.fail("connect issued no refresh token"));

    expect((yield* authJson(shop, "/api/auth/revoke-sessions", { method: "POST", headers: { cookie: shop.cookie, origin } })).status).toBe(200);
    expect(yield* sessionsOf(shop)).toEqual([]);
    expect((yield* raw(shop, renewed.access_token)).status).toBe(401);
    expect(yield* refresh(shop, clientId, renewed.refresh_token ?? expect.fail("refresh issued no refresh token")))
      .toMatchObject(STOPPED);
  }).pipe(Effect.scoped), 30_000);

it.live("signing out of a browser leaves an agent reconnected from another after a disconnect", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    yield* connectTokens(shop, clientId);
    expect((yield* disconnect(shop)).status).toBe(200);
    yield* aMinuteLater(shop);
    const elsewhere = { ...shop, cookie: yield* signIn(shop) };
    const there = yield* connectTokens(elsewhere, clientId);

    expect((yield* authJson(shop, "/api/auth/sign-out", { method: "POST", headers: { cookie: shop.cookie, origin } })).status).toBe(200);
    expect((yield* raw(shop, there.access_token)).status).toBe(200);
    yield* refreshedAccess(shop, clientId, there.refresh_token ?? expect.fail("connect issued no refresh token"));
  }).pipe(Effect.scoped), 30_000);

const signOut = (shop: Shop) => authJson(shop, "/api/auth/sign-out", { method: "POST", headers: { cookie: shop.cookie, origin } });
const REVOKED = { status: 400, body: { error: "invalid_grant", error_description: "the connection was revoked" } };
/** A refresh token a sign-out deleted, which the provider no longer finds. */
const STOPPED = { status: 400, body: { error: "invalid_grant" } };

it.live("signing out disconnects the agent even when it holds no refresh token", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const issued = yield* connectTokens(shop, yield* registerAgent(shop));
    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.delete(oauthRefreshToken);
    }));

    expect((yield* signOut(shop)).status).toBe(200);
    expect((yield* raw(shop, issued.access_token)).status).toBe(401);
  }).pipe(Effect.scoped), 30_000);

it.live("signing out with a session that has lapsed still disconnects the agents allowed from it", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const issued = yield* connectTokens(shop, yield* registerAgent(shop));
    yield* lapseSessions(shop);

    expect((yield* signOut(shop)).status).toBe(200);
    expect(yield* sessionsOf(shop)).toEqual([]);
    expect((yield* raw(shop, issued.access_token)).status).toBe(401);
  }).pipe(Effect.scoped), 30_000);

it.live("signing out of another browser disconnects an agent whose own browser's sign-in ran out", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const issued = yield* connectTokens(shop, clientId);
    yield* lapseSessions(shop);
    yield* authJson(shop, "/api/auth/get-session", { method: "GET", headers: { cookie: shop.cookie } });
    const later = { ...shop, cookie: yield* signIn(shop) };
    expect((yield* raw(shop, issued.access_token)).status).toBe(200);

    expect((yield* signOut(later)).status).toBe(200);
    expect((yield* raw(shop, issued.access_token)).status).toBe(401);
    expect(yield* refresh(shop, clientId, issued.refresh_token ?? expect.fail("connect issued no refresh token"))).toMatchObject(STOPPED);
  }).pipe(Effect.scoped), 30_000);

it.live("a code the agent hasn't redeemed mints nothing once its browser signs out", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const pending = yield* issueCode(shop, yield* registerAgent(shop));

    expect((yield* signOut(shop)).status).toBe(200);
    expect((yield* redeem(shop, pending)).status).toBe(400);
  }).pipe(Effect.scoped), 30_000);

it.live("an agent allowed again from a second browser stays connected when the first signs out", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    yield* connectTokens(shop, clientId);
    const elsewhere = { ...shop, cookie: yield* signIn(shop) };
    const there = yield* connectTokens(elsewhere, clientId);

    expect((yield* signOut(shop)).status).toBe(200);
    expect((yield* raw(shop, there.access_token)).status).toBe(200);
    yield* refreshedAccess(shop, clientId, there.refresh_token ?? expect.fail("connect issued no refresh token"));
  }).pipe(Effect.scoped), 30_000);

it.live("revoking a CLI-marked session that allowed an agent disconnects it", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const cli = { ...shop, cookie: yield* signIn(shop, `${CLI_USER_AGENT_PREFIX}test`) };
    const issued = yield* connectTokens(cli, yield* registerAgent(cli));
    const [device] = yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      return yield* drizzle.select({ id: session.id }).from(session).where(sql`${session.userAgent} like ${`${CLI_USER_AGENT_PREFIX}%`}`);
    }));
    const bo: Caller = { ...shop.ada, userId: shop.boId, credential: { kind: "session", id: "session-bo" } };

    yield* shop.provided(revokeCredential(bo, device?.id ?? expect.fail("no CLI session")));
    expect((yield* raw(shop, issued.access_token)).status).toBe(401);
  }).pipe(Effect.scoped), 30_000);

/** The migration's backfill, run again over grants that stand as one made before it left them. */
const BACKFILL = readFileSync(new URL("../../../drizzle/20261102120309_oauth_consent_session/migration.sql", import.meta.url), "utf8")
  .split("--> statement-breakpoint").at(-1) ?? expect.fail("the migration has no backfill");
/** Drop every link and run the backfill again; `signedOut` first clears the tokens' session, as main's sign-out left them. */
const asBeforeMigration = (shop: Shop, signedOut: boolean) => shop.provided(Effect.gen(function* () {
  const { drizzle } = yield* Database;
  yield* drizzle.delete(oauthConsentSession);
  if (signedOut) yield* drizzle.update(oauthRefreshToken).set({ sessionId: null });
  yield* drizzle.execute(sql.raw(BACKFILL));
}));

it.live("the backfill keeps a grant whose browser is signed in, and leaves one main had already signed out stopped", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const kept = yield* connectTokens(shop, yield* registerAgent(shop));
    yield* asBeforeMigration(shop, false);
    expect((yield* raw(shop, kept.access_token)).status).toBe(200);

    const signedOut = yield* connectTokens(shop, yield* registerAgent(shop));
    yield* asBeforeMigration(shop, true);
    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.delete(session).where(eq(session.userId, shop.boId));
    }));
    expect((yield* raw(shop, signedOut.access_token)).status).toBe(401);
    expect((yield* raw(shop, kept.access_token)).status).toBe(401);
  }).pipe(Effect.scoped), 30_000);

it.live("connecting again leaves an agent main had signed out stopped, though the backfill recorded no browser for it", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const old = yield* connectTokens(shop, clientId);
    yield* asBeforeMigration(shop, true);
    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.delete(session).where(eq(session.userId, shop.boId));
    }));
    yield* aMinuteLater(shop);

    const renewed = yield* connectTokens({ ...shop, cookie: yield* signIn(shop) }, clientId);
    expect((yield* raw(shop, renewed.access_token)).status).toBe(200);
    expect((yield* raw(shop, old.access_token)).status).toBe(401);
    expect(yield* refresh(shop, clientId, old.refresh_token ?? expect.fail("connect issued no refresh token"))).toEqual(REVOKED);
  }).pipe(Effect.scoped), 30_000);

it.live("signing out one of two browsers that allowed the same client stops the agent it connected and leaves the other's", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const here = yield* connectTokens(shop, clientId);
    const elsewhere = { ...shop, cookie: yield* signIn(shop) };
    const there = yield* connectTokens(elsewhere, clientId);

    expect((yield* signOut(elsewhere)).status).toBe(200);
    expect((yield* raw(shop, there.access_token)).status).toBe(401);
    expect(yield* refresh(shop, clientId, there.refresh_token ?? expect.fail("connect issued no refresh token"))).toMatchObject(STOPPED);
    expect((yield* raw(shop, here.access_token)).status).toBe(200);
    const renewed = yield* refreshedAccess(shop, clientId, here.refresh_token ?? expect.fail("connect issued no refresh token"));
    expect((yield* raw(shop, renewed.access_token)).status).toBe(200);
  }).pipe(Effect.scoped), 30_000);

it.live("the backfill leaves an agent main had signed out stopped, though another browser allowed the same client", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const here = yield* connectTokens(shop, clientId);
    const elsewhere = { ...shop, cookie: yield* signIn(shop, "other-browser") };
    const there = yield* connectTokens(elsewhere, clientId);
    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.delete(oauthConsentSession);
      yield* drizzle.delete(session).where(and(eq(session.userId, shop.boId), eq(session.userAgent, "other-browser")));
      yield* drizzle.execute(sql.raw(BACKFILL));
    }));

    expect((yield* raw(shop, there.access_token)).status).toBe(401);
    const renewed = yield* refresh(shop, clientId, there.refresh_token ?? expect.fail("connect issued no refresh token"));
    if (renewed.status === 200) expect((yield* raw(shop, Schema.decodeUnknownSync(Issued)(renewed.body).access_token)).status).toBe(401);
    expect((yield* raw(shop, here.access_token)).status).toBe(200);
  }).pipe(Effect.scoped), 30_000);

it.live("two browsers that allowed one agent, signed out at once from the account page, both disconnect it", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    yield* connectTokens(shop, clientId);
    const there = yield* connectTokens({ ...shop, cookie: yield* signIn(shop) }, clientId);
    const browsers = yield* sessionsOf(shop);
    expect(browsers).toHaveLength(2);

    yield* Effect.all(browsers.map((browser) => shop.provided(revokeAccountSession({ userId: shop.boId }, browser.id))), { concurrency: "unbounded" });
    expect((yield* raw(shop, there.access_token)).status).toBe(401);
    expect(yield* refresh(shop, clientId, there.refresh_token ?? expect.fail("connect issued no refresh token"))).toMatchObject(STOPPED);
  }).pipe(Effect.scoped), 30_000);

it.live("connecting again after signing out makes a new grant, and the old credentials stay stopped", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const old = yield* connectTokens(shop, clientId);
    expect((yield* signOut(shop)).status).toBe(200);
    yield* aMinuteLater(shop);

    const later = { ...shop, cookie: yield* signIn(shop) };
    const renewed = yield* connectTokens(later, clientId);
    expect((yield* raw(shop, renewed.access_token)).status).toBe(200);
    expect((yield* raw(shop, old.access_token)).status).toBe(401);
    expect(yield* refresh(shop, clientId, old.refresh_token ?? expect.fail("connect issued no refresh token"))).toMatchObject(STOPPED);
  }).pipe(Effect.scoped), 30_000);

it.live("a grant with no browser recorded acts while its token's session does, as before the record", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const issued = yield* connectTokens(shop, yield* registerAgent(shop));
    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.delete(oauthConsentSession);
    }));
    expect((yield* raw(shop, issued.access_token)).status).toBe(200);

    yield* lapseSessions(shop);
    expect((yield* raw(shop, issued.access_token)).status).toBe(401);
  }).pipe(Effect.scoped), 30_000);

it.live("a second browser allowing the agent while the first signs out leaves it connected through the second", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    yield* connectTokens(shop, clientId);
    const elsewhere = { ...shop, cookie: yield* signIn(shop) };

    const [signedOut, there] = yield* Effect.all([signOut(shop), connectTokens(elsewhere, clientId)], { concurrency: "unbounded" });
    expect(signedOut.status).toBe(200);
    expect((yield* raw(shop, there.access_token)).status).toBe(200);
    yield* refreshedAccess(shop, clientId, there.refresh_token ?? expect.fail("connect issued no refresh token"));
  }).pipe(Effect.scoped), 30_000);

it.live("signing a browser out from the account page disconnects the agents connected from it", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const issued = yield* connectTokens(shop, clientId);
    const [browser] = yield* sessionsOf(shop);

    yield* shop.provided(revokeAccountSession({ userId: shop.boId }, browser?.id ?? expect.fail("Bo has no session")));
    expect(yield* sessionsOf(shop)).toEqual([]);
    expect((yield* raw(shop, issued.access_token)).status).toBe(401);
    expect(yield* refresh(shop, clientId, issued.refresh_token ?? expect.fail("connect issued no refresh token")))
      .toMatchObject(STOPPED);
  }).pipe(Effect.scoped), 30_000);

it.live("disabling the agent's client turns its token away", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const token = yield* connect(shop, clientId);
    expect((yield* raw(shop, token)).status).toBe(200);

    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.update(oauthClient).set({ disabled: true }).where(eq(oauthClient.clientId, clientId));
    }));
    expect((yield* raw(shop, token)).status).toBe(401);
  }).pipe(Effect.scoped), 30_000);

it.live("a Ployz token on /mcp is turned away with what to use instead", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const refused = yield* raw(shop, `ployz_${"a".repeat(40)}`);
    expect(refused.status).toBe(401);
    expect(refused.headers.get("www-authenticate")).toMatch(/^Bearer /);
    const body = yield* Effect.promise(() => refused.json());
    expect(body).toMatchObject({ error: { message: "/mcp takes a Connect sign-in, not a Ployz token. For a token, run ployz mcp with PLOYZ_KEY." } });
  }).pipe(Effect.scoped), 30_000);

it.live("leaving Shop ends the grant, and neither rejoining nor connecting again revives its credentials", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const old = yield* connectTokens(shop, clientId);
    const oldRefreshToken = old.refresh_token ?? expect.fail("no refresh token was issued");
    expect((yield* raw(shop, old.access_token)).status).toBe(200);

    yield* shop.provided(removeMembership(ORGANIZATION, shop.boId, shop.boId));
    expect((yield* raw(shop, old.access_token)).status).toBe(401);
    yield* aMinuteLater(shop);
    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.insert(member).values({ userId: shop.boId, organizationId: ORGANIZATION, role: "owner" });
    }));
    expect((yield* raw(shop, old.access_token)).status).toBe(401);

    const renewed = yield* connect(shop, clientId);
    expect((yield* raw(shop, renewed)).status).toBe(200);
    expect((yield* raw(shop, old.access_token)).status).toBe(401);
    expect(yield* refresh(shop, clientId, oldRefreshToken))
      .toEqual({ status: 400, body: { error: "invalid_grant", error_description: "the connection was revoked" } });
  }).pipe(Effect.scoped), 30_000);

it.live("a membership that ends outside removeMembership leaves a consent that Allow replaces after rejoining", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const old = yield* connectTokens(shop, clientId);
    const oldRefreshToken = old.refresh_token ?? expect.fail("no refresh token was issued");

    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.delete(member).where(sql`${member.userId} = ${shop.boId}`);
    }));
    yield* aMinuteLater(shop);
    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.insert(member).values({ userId: shop.boId, organizationId: ORGANIZATION, role: "owner" });
    }));

    const renewed = yield* connect(shop, clientId);
    expect((yield* raw(shop, renewed)).status).toBe(200);
    expect((yield* raw(shop, old.access_token)).status).toBe(401);
    expect(yield* refresh(shop, clientId, oldRefreshToken))
      .toEqual({ status: 400, body: { error: "invalid_grant", error_description: "the connection was revoked" } });
  }).pipe(Effect.scoped), 30_000);

it.live("/connect names the agent asking and the host its code returns to, and names none for a tampered link", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const { toConnect } = yield* authorize(shop, yield* registerAgent(shop));
    const choices = (pageQuery: string) => shop.provided(connectChoices(new Headers({ cookie: shop.cookie }), pageQuery));
    const signed = toConnect.search.slice(1);
    expect((yield* choices(signed))?.agent).toEqual({ name: "test agent", host: "127.0.0.1:9999", publisher: null });

    const tampered = new URLSearchParams(signed);
    tampered.set("redirect_uri", "https://attacker.example/callback");
    expect((yield* choices(tampered.toString()))?.agent).toBeNull();
  }).pipe(Effect.scoped), 30_000);

it.live("/connect picks the Organization the session acts in, not the first one listed", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const { toConnect } = yield* authorize(shop, yield* registerAgent(shop));
    const choices = shop.provided(connectChoices(new Headers({ cookie: shop.cookie }), toConnect.search.slice(1)));
    yield* shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.insert(organization).values({ id: OTHER_ORGANIZATION, name: "Another", slug: "another" });
      yield* drizzle.insert(member).values({ userId: shop.boId, organizationId: OTHER_ORGANIZATION, role: "owner" });
      yield* drizzle.update(session).set({ activeOrganizationId: ORGANIZATION }).where(eq(session.userId, shop.boId));
    }));
    const picked = yield* choices;
    expect(picked?.organizations.map((choice) => choice.slug)[0]).toBe("another");
    expect(picked?.selected).toBe(ORGANIZATION);
  }).pipe(Effect.scoped), 30_000);

it.live("a parameter the browser adds to /connect leaves the consent standing", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const issued = yield* connectTokens(shop, yield* registerAgent(shop), (signed) => `${signed}&utm_source=newsletter`);
    expect((yield* raw(shop, issued.access_token)).status).toBe(200);
  }).pipe(Effect.scoped), 30_000);

it.live("disconnecting stops the grant's refresh token, even after the agent connects again", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const old = yield* connectTokens(shop, clientId);
    const refreshToken = old.refresh_token ?? expect.fail("connect issued no refresh token");

    expect((yield* disconnect(shop)).status).toBe(200);
    expect((yield* raw(shop, old.access_token)).status).toBe(401);
    yield* aMinuteLater(shop);
    expect((yield* raw(shop, yield* connect(shop, clientId))).status).toBe(200);

    expect((yield* refresh(shop, clientId, refreshToken)).status).toBe(400);
  }).pipe(Effect.scoped), 30_000);

it.live("disconnecting stops every code the agent hasn't redeemed, however many it holds", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    yield* connectTokens(shop, clientId);
    const pending = yield* Effect.forEach(Array.from({ length: 101 }), () => issueCode(shop, clientId));

    expect((yield* disconnect(shop)).status).toBe(200);
    yield* aMinuteLater(shop);
    expect((yield* raw(shop, yield* connect(shop, clientId))).status).toBe(200);

    const statuses = yield* Effect.forEach(pending, (code) => redeem(shop, code).pipe(Effect.map((answer) => answer.status)));
    expect(new Set(statuses)).toEqual(new Set([400]));
  }).pipe(Effect.scoped), 60_000);

it.live("a refresh token made while disconnected mints nothing after the agent connects again", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    yield* connectTokens(shop, clientId);

    expect((yield* disconnect(shop)).status).toBe(200);
    const late = yield* plantRefreshToken(shop, clientId);
    yield* aMinuteLater(shop);
    const renewed = yield* connectTokens(shop, clientId);
    expect((yield* raw(shop, renewed.access_token)).status).toBe(200);

    expect((yield* refresh(shop, clientId, late)).status).toBe(400);
    expect((yield* refresh(shop, clientId, renewed.refresh_token ?? expect.fail("reconnect issued no refresh token"))).status).toBe(200);
  }).pipe(Effect.scoped), 30_000);

it.live("someone else's refused disconnect doesn't keep Bo's old credentials alive", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const old = yield* connectTokens(shop, clientId);
    const refreshToken = old.refresh_token ?? expect.fail("connect issued no refresh token");
    const pending = yield* issueCode(shop, clientId);
    const consentId = yield* onlyConsent(shop);
    const outsider = yield* signUp(shop.run, "outsider@example.test");

    expect((yield* consentCall(shop, "/api/auth/oauth2/delete-consent", { id: consentId }, outsider)).status).toBe(401);
    expect((yield* disconnect(shop)).status).toBe(200);
    yield* aMinuteLater(shop);
    expect((yield* raw(shop, yield* connect(shop, clientId))).status).toBe(200);

    expect((yield* redeem(shop, pending)).status).toBe(400);
    expect((yield* refresh(shop, clientId, refreshToken)).status).toBe(400);
  }).pipe(Effect.scoped), 30_000);

it.live("a code redeemed while disconnected yields no refresh token that works after the agent connects again", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    yield* connectTokens(shop, clientId);
    const pending = yield* issueCode(shop, clientId);

    expect((yield* disconnect(shop)).status).toBe(200);
    const redeemed = yield* redeem(shop, pending);
    const minted = redeemed.status === 200 ? Schema.decodeUnknownSync(Issued)(redeemed.body).refresh_token : undefined;
    expect((yield* raw(shop, yield* connect(shop, clientId))).status).toBe(200);

    if (minted !== undefined) expect((yield* refresh(shop, clientId, minted)).status).toBe(400);
    expect(redeemed.status).toBe(400);
  }).pipe(Effect.scoped), 30_000);

/**
 * A token request that passed the hook's check but hasn't consumed its credential yet, held at the provider's own read
 * of it, with Bo disconnecting and connecting again meanwhile. The hook's own read of the credential row comes first,
 * so the held read is the second one on that table.
 */
const resumedAfterReconnect = Effect.fn(function* (shop: Shop, clientId: string, kind: "code" | "refresh") {
  const old = yield* connectTokens(shop, clientId);
  const pending = yield* issueCode(shop, clientId);
  yield* aMinuteLater(shop);
  const request = kind === "code"
    ? { hold: yield* holdRead(verification, 1), send: redeem(shop, pending) }
    : { hold: yield* holdRead(oauthRefreshToken, 1), send: refresh(shop, clientId, old.refresh_token ?? expect.fail("connect issued no refresh token")) };
  const inFlight = yield* Effect.forkScoped(request.send);
  yield* request.hold.reached;

  const renewed = yield* Effect.gen(function* () {
    expect((yield* disconnect(shop)).status).toBe(200);
    yield* aMinuteLater(shop);
    return yield* connectTokens(shop, clientId);
  }).pipe(Effect.ensuring(request.hold.release));
  const answered = yield* Fiber.join(inFlight);
  expect((yield* raw(shop, renewed.access_token)).status).toBe(200);
  return answered;
});

it.live("a redemption held after its check, resumed after a disconnect and reconnect, mints nothing", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const answered = yield* resumedAfterReconnect(shop, yield* registerAgent(shop), "code");
    expect(answered).toEqual({ status: 400, body: { error: "invalid_grant", error_description: "the connection was revoked" } });
  }).pipe(Effect.scoped), 30_000);

it.live("a refresh held after its check, resumed after a disconnect and reconnect, mints nothing", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const answered = yield* resumedAfterReconnect(shop, yield* registerAgent(shop), "refresh");
    expect(answered).toEqual({ status: 400, body: { error: "invalid_grant", error_description: "the connection was revoked" } });
  }).pipe(Effect.scoped), 30_000);

it.live("a redemption without a resource, held and resumed after a disconnect and reconnect, leaves nothing that reaches /mcp", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const pending = yield* issueCode(shop, clientId, undefined, null);
    yield* aMinuteLater(shop);
    const hold = yield* holdRead(verification, 1);
    const inFlight = yield* Effect.forkScoped(redeem(shop, pending, null));
    // A request refused before the provider reads its code never reaches the hold, and has nothing left to resume.
    const paused = yield* Effect.raceFirst(Effect.as(hold.reached, true), Effect.as(Fiber.await(inFlight), false));
    held = undefined;
    if (paused) {
      yield* Effect.gen(function* () {
        expect((yield* disconnect(shop)).status).toBe(200);
        yield* aMinuteLater(shop);
        const renewed = yield* redeem(shop, yield* issueCode(shop, clientId, undefined, null));
        expect((yield* raw(shop, Schema.decodeUnknownSync(Issued)(renewed.body).access_token)).status).toBe(200);
      }).pipe(Effect.ensuring(hold.release));
    }
    const answered = yield* Fiber.join(inFlight);
    const issued = Schema.decodeUnknownOption(Issued)(answered.body);
    if (Option.isSome(issued)) {
      expect((yield* raw(shop, issued.value.access_token)).status).toBe(401);
      const renewable = issued.value.refresh_token;
      if (renewable !== undefined) expect((yield* refresh(shop, clientId, renewable)).status).toBe(400);
    }
    expect(answered.status).toBe(400);
  }).pipe(Effect.scoped), 30_000);

it.live("a token request without a resource is refused, for a code, a refresh token and a padded grant type", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const issued = yield* connectTokens(shop, clientId);
    const refreshToken = issued.refresh_token ?? expect.fail("connect issued no refresh token");
    const unaddressed = { status: 400, body: { error: "invalid_target", error_description: `a token is only issued for ${MCP}` } };
    expect(yield* redeem(shop, yield* issueCode(shop, clientId), null)).toEqual(unaddressed);
    expect(yield* redeem(shop, yield* issueCode(shop, clientId, undefined, null), null)).toEqual(unaddressed);
    expect(yield* refresh(shop, clientId, refreshToken, null)).toEqual(unaddressed);
    const padded = yield* issueCode(shop, clientId, undefined, null);
    expect(yield* authJson(shop, "/api/auth/oauth2/token", {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: form({ grant_type: " authorization_code ", code: padded.code, redirect_uri: REDIRECT, client_id: clientId, code_verifier: padded.verifier }).toString(),
    })).toEqual(unaddressed);
    expect((yield* refresh(shop, clientId, refreshToken)).status).toBe(200);
  }).pipe(Effect.scoped), 30_000);

it.live("disconnecting a consent id that isn't one answers 404", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    for (const id of ["", "not-a-consent"]) {
      expect((yield* consentCall(shop, "/api/auth/oauth2/delete-consent", { id })).status).toBe(404);
    }
  }).pipe(Effect.scoped), 30_000);

it.live("taking the ployz scope off the consent turns the next call away", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const token = yield* connect(shop, yield* registerAgent(shop));
    expect((yield* raw(shop, token)).status).toBe(200);

    expect((yield* consentCall(shop, "/api/auth/oauth2/update-consent", { id: yield* onlyConsent(shop), update: { scopes: [] } })).status).toBe(200);
    expect((yield* raw(shop, token)).status).toBe(401);
  }).pipe(Effect.scoped), 30_000);

const metadata = (shop: Shop, path: string) =>
  Effect.promise(async () => {
    const response = await shop.run(serveMcpMetadata(new Request(`${origin}${path}`)));
    expect(response.status).toBe(200);
    const body: unknown = await response.json();
    return body;
  });

it.live("a self-hosted Cloud names its own address as the resource and issuer, and a connected agent lists and calls the tools", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud({ selfHosted: true });
    const issuer = `${origin}/api/auth`;
    for (const path of ["/.well-known/oauth-protected-resource/mcp", "/.well-known/oauth-protected-resource"]) {
      expect(yield* metadata(shop, path)).toMatchObject({ resource: MCP, authorization_servers: [issuer] });
    }
    for (const path of ["/.well-known/oauth-authorization-server/api/auth", "/.well-known/oauth-authorization-server"]) {
      expect(yield* metadata(shop, path)).toMatchObject({
        issuer,
        authorization_endpoint: `${issuer}/oauth2/authorize`,
        token_endpoint: `${issuer}/oauth2/token`,
        registration_endpoint: `${issuer}/oauth2/register`,
      });
    }
    const agent = yield* agentWith(shop, yield* connect(shop, yield* registerAgent(shop)));
    const { tools } = yield* Effect.promise(() => agent.client.listTools());
    expect(tools.map((tool) => tool.name)).toEqual(expect.arrayContaining(["environment_show", "deploy", "send_feedback"]));
    expect(yield* agent.call("environment_show", SHOP)).toMatchObject({ isError: false, body: { ok: true } });
  }).pipe(Effect.scoped), 30_000);

for (const [field, url] of [["backchannel_logout_uri", "https://agent.example.com/logout"], ["jwks_uri", "https://agent.example.com/jwks"]] as const) {
  it.live(`registering a client with a ${field} Cloud would fetch is refused`, () =>
    Effect.gen(function* () {
      const shop = yield* shopCloud({ selfHosted: true });
      const registered = yield* authJson(shop, "/api/auth/oauth2/register", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          client_name: "test agent", redirect_uris: [REDIRECT], token_endpoint_auth_method: "none",
          grant_types: ["authorization_code", "refresh_token"], response_types: ["code"], [field]: url,
        }),
      });
      expect(registered).toMatchObject({ status: 400, body: { error: "invalid_client_metadata", error_description: `${field} isn't supported` } });
      const clients = yield* shop.provided(Effect.flatMap(Database, ({ drizzle }) => drizzle.select().from(oauthClient)));
      expect(clients).toEqual([]);
    }).pipe(Effect.scoped), 30_000);
}

it.live("a Cloud on a plain HTTP address still signs people in, and serves no remote agent routes", () =>
  Effect.gen(function* () {
    const internal = "http://cloud.internal";
    const services = yield* storeTestCloudWith(AuthLive, { env: { APP_URL: internal } });
    const run = Effect.runPromiseWith(services);
    const signedUp = yield* Effect.promise(() => run(serveAuth(new Request(`${internal}/api/auth/sign-up/email`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ email: "bo@example.test", name: "bo", password: "correct-horse-battery-staple" }),
    }))));
    expect(signedUp.status).toBe(200);
    const statuses = yield* Effect.promise(() => Promise.all([
      run(serveRemoteMcp(new Request(`${internal}/mcp`, { method: "POST" }))),
      run(serveMcpMetadata(new Request(`${internal}/.well-known/oauth-protected-resource/mcp`))),
      run(serveMcpMetadata(new Request(`${internal}/.well-known/oauth-authorization-server`))),
      run(serveAuth(new Request(`${internal}/api/auth/oauth2/register`, { method: "POST" }))),
    ].map((response) => response.then((answered) => answered.status))));
    expect(new Set(statuses)).toEqual(new Set([404]));
  }).pipe(Effect.scoped), 30_000);

it.live("a self-hosted Cloud doesn't serve ployz.dev's MCP Registry proof", () =>
  Effect.gen(function* () {
    const { run } = yield* cloudOf(false);
    const response = yield* Effect.promise(() => run(serveRegistryProof(new Request(`${origin}/.well-known/mcp-registry-auth`))));
    expect(response.status).toBe(404);
  }).pipe(Effect.scoped), 30_000);

it.live("a hosted Cloud serves the MCP Registry its domain proof", () =>
  Effect.gen(function* () {
    const { run } = yield* cloudOf(true);
    const response = yield* Effect.promise(() => run(serveRegistryProof(new Request(`${origin}/.well-known/mcp-registry-auth`))));
    expect(response.status).toBe(200);
    expect(yield* Effect.promise(() => response.text())).toMatch(/^v=MCPv1; k=ed25519; p=[A-Za-z0-9+/]{43}=$/);
  }).pipe(Effect.scoped), 30_000);

it.live("an agent that asks only for the challenged ployz scope still gets a refresh token that works", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const issued = yield* redeem(shop, yield* issueCode(shop, clientId, undefined, MCP, "ployz"));
    const { refresh_token } = Schema.decodeUnknownSync(Issued)(issued.body);
    const renewed = yield* refresh(shop, clientId, refresh_token ?? expect.fail("connect issued no refresh token"));
    expect(renewed.status).toBe(200);
    yield* raw(shop, Schema.decodeUnknownSync(Issued)(renewed.body).access_token).pipe(Effect.map((response) => expect(response.status).toBe(200)));
  }).pipe(Effect.scoped), 30_000);

it.live("an agent that authorizes by POST with only ployz consents once and gets a refresh token", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const verifier = randomBytes(32).toString("base64url");
    const asked = yield* Effect.promise(() => shop.run(serveAuth(new Request(`${origin}/api/auth/oauth2/authorize`, {
      method: "POST",
      headers: { cookie: shop.cookie, "content-type": "application/x-www-form-urlencoded" },
      body: form({
        response_type: "code", client_id: clientId, redirect_uri: REDIRECT, scope: "ployz", state: "state-1",
        code_challenge: createHash("sha256").update(verifier).digest("base64url"), code_challenge_method: "S256", resource: MCP,
      }).toString(),
    }))));
    const location = asked.headers.get("location") ?? Schema.decodeUnknownSync(Schema.Struct({ url: Schema.String }))(yield* Effect.promise(() => asked.json())).url;
    const toConnect = new URL(location, origin);
    expect(toConnect.pathname).toBe("/connect");
    const decided = yield* shop.provided(connectAgent(new Headers({ cookie: shop.cookie }), {
      organizationId: ORGANIZATION, accept: true, oauthQuery: toConnect.search.slice(1),
    }));
    const code = new URL(decided.url).searchParams.get("code") ?? expect.fail(`consent answered ${decided.url}`);
    const issued = Schema.decodeUnknownSync(Issued)((yield* redeem(shop, { clientId, code, verifier })).body);
    expect(issued.refresh_token).toBeDefined();
  }).pipe(Effect.scoped), 30_000);

it.live("the account page lists a connected agent, and disconnecting it there stops it at once", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const issued = yield* connectTokens(shop, clientId);
    const bo = { userId: shop.boId };

    const [agent, ...others] = yield* shop.provided(listConnectedAgents(bo));
    expect(others).toEqual([]);
    expect(agent).toMatchObject({ name: "test agent", organization: expect.any(String), allowedAt: expect.any(String) });
    yield* shop.provided(disconnectAgent(bo, agent?.id ?? expect.fail("no agent listed")));

    expect(yield* shop.provided(listConnectedAgents(bo))).toEqual([]);
    expect((yield* raw(shop, issued.access_token)).status).toBe(401);
    expect(yield* refresh(shop, clientId, issued.refresh_token ?? expect.fail("connect issued no refresh token"))).toMatchObject(STOPPED);
  }).pipe(Effect.scoped), 30_000);

it.live("the account page lists an agent whose browser lapsed, and drops each agent a sign-out disconnects", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const lapsed = yield* registerAgent(shop);
    yield* connectTokens(shop, lapsed);
    yield* lapseSessions(shop);
    const signedOut = { ...shop, cookie: yield* signIn(shop) };
    yield* connectTokens(signedOut, yield* registerAgent(signedOut));
    const bo = { userId: shop.boId };
    expect(yield* shop.provided(listConnectedAgents(bo))).toHaveLength(2);

    expect((yield* signOut(signedOut)).status).toBe(200);
    expect(yield* shop.provided(listConnectedAgents(bo))).toEqual([]);
  }).pipe(Effect.scoped), 30_000);

it.live("disconnecting another member's agent does nothing", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const issued = yield* connectTokens(shop, yield* registerAgent(shop));
    const [agent] = yield* shop.provided(listConnectedAgents({ userId: shop.boId }));

    yield* shop.provided(disconnectAgent(shop.ada, agent?.id ?? expect.fail("no agent listed")));
    expect((yield* raw(shop, issued.access_token)).status).toBe(200);
  }).pipe(Effect.scoped), 30_000);

it.live("a sign-out of the browser that is allowing an agent waits for the Allow, then disconnects it", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const clientId = yield* registerAgent(shop);
    const { toConnect, verifier } = yield* authorize(shop, clientId);
    const hold = yield* holdRead(oauthConsent);
    const allowing = yield* Effect.forkScoped(shop.provided(connectAgent(new Headers({ cookie: shop.cookie }), {
      organizationId: ORGANIZATION, accept: true, oauthQuery: toConnect.search.slice(1),
    })));
    yield* hold.reached;
    const signingOut = yield* Effect.forkScoped(signOut(shop));
    const waitingOnGrants = shop.provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      return yield* drizzle.execute<{ waiting: number }>(
        sql`select count(*)::int as waiting from pg_locks where locktype = 'advisory' and not granted
          and database = (select oid from pg_database where datname = current_database())
          and objid::bigint = hashtext(${`agent-grants:${shop.boId}`})::bigint & 4294967295`, "objects");
    }));
    yield* Effect.promise(() => vi.waitFor(async () => {
      expect((await Effect.runPromise(waitingOnGrants))[0]?.waiting).toBe(1);
    }, { timeout: 10_000 })).pipe(Effect.ensuring(hold.release));

    const decided = yield* Fiber.join(allowing);
    expect((yield* Fiber.join(signingOut)).status).toBe(200);
    const code = new URL(decided.url).searchParams.get("code") ?? expect.fail(`consent answered ${decided.url}`);
    expect((yield* redeem(shop, { clientId, code, verifier })).status).toBe(400);
  }).pipe(Effect.scoped), 30_000);

for (const path of ["/revoke-session", "/revoke-other-sessions"] as const) {
  it.live(`${path} disconnects an agent whose own browser's sign-in ran out`, () =>
    Effect.gen(function* () {
      const shop = yield* shopCloud();
      const clientId = yield* registerAgent(shop);
      const issued = yield* connectTokens(shop, clientId);
      yield* lapseSessions(shop);
      yield* authJson(shop, "/api/auth/get-session", { method: "GET", headers: { cookie: shop.cookie } });
      const later = { ...shop, cookie: yield* signIn(shop) };
      yield* signIn(shop);
      const [newest] = yield* shop.provided(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        return yield* drizzle.select({ token: session.token }).from(session).where(eq(session.userId, shop.boId))
          .orderBy(desc(session.createdAt)).limit(1);
      }));

      const body = path === "/revoke-session" ? { token: newest?.token ?? expect.fail("no session") } : {};
      const revoked = yield* authJson(later, `/api/auth${path}`, {
        method: "POST",
        headers: { cookie: later.cookie, origin, "content-type": "application/json" },
        body: JSON.stringify(body),
      });
      expect(revoked.status).toBe(200);
      expect((yield* raw(shop, issued.access_token)).status).toBe(401);
      expect(yield* refresh(shop, clientId, issued.refresh_token ?? expect.fail("connect issued no refresh token"))).toMatchObject(STOPPED);
    }).pipe(Effect.scoped), 30_000);
}

const CIMD_CLIENT = "https://agent.example/oauth/client.json";

function clientDocument(clientId: string) {
  return {
    client_id: clientId, client_name: "Example Agent", redirect_uris: [REDIRECT], token_endpoint_auth_method: "none",
    grant_types: ["authorization_code", "refresh_token"], response_types: ["code"],
  };
}

const authorizeAnswer = Effect.fn(function* (shop: Shop, clientId: string, redirect = REDIRECT, scope = "ployz offline_access") {
  const url = new URL("/api/auth/oauth2/authorize", origin);
  url.search = form({
    response_type: "code", client_id: clientId, redirect_uri: redirect, scope, state: "state-1",
    code_challenge: createHash("sha256").update(randomBytes(32)).digest("base64url"), code_challenge_method: "S256", resource: MCP,
  }).toString();
  const asked = yield* Effect.promise(() => shop.run(serveAuth(new Request(url, { headers: { cookie: shop.cookie } }))));
  const location = asked.headers.get("location");
  const text = yield* Effect.promise(() => asked.text());
  return { status: asked.status, location: location === null ? null : new URL(location, origin), body: text === "" ? null : JSON.parse(text) };
});

const storedClients = (shop: Shop, clientId: string) => shop.provided(Effect.gen(function* () {
  const { drizzle } = yield* Database;
  return yield* drizzle.select({ clientId: oauthClient.clientId }).from(oauthClient).where(eq(oauthClient.clientId, clientId));
}));

const issuerOf = Effect.fn(function* (shop: Shop) {
  const metadata = yield* Effect.promise(() => shop.run(serveMcpMetadata(new Request(`${origin}/.well-known/oauth-authorization-server`))));
  return Schema.decodeUnknownSync(Schema.Struct({
    issuer: Schema.String,
    client_id_metadata_document_supported: Schema.Literal(true),
    authorization_response_iss_parameter_supported: Schema.Literal(true),
    token_endpoint_auth_methods_supported: Schema.Array(Schema.String),
  }))(yield* Effect.promise(() => metadata.json()));
});

it.live("an agent named by its metadata document's URL connects without registering, /connect shows that host, and its token works", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const metadata = yield* issuerOf(shop);
    expect(metadata.token_endpoint_auth_methods_supported).toContain("none");
    documents.set(CIMD_CLIENT, { document: clientDocument(CIMD_CLIENT) });

    const { toConnect, verifier } = yield* authorize(shop, CIMD_CLIENT);
    const choices = yield* shop.provided(connectChoices(new Headers({ cookie: shop.cookie }), toConnect.search.slice(1)));
    expect(choices?.agent).toEqual({ name: "Example Agent", host: "127.0.0.1:9999", publisher: "agent.example" });

    const decided = yield* shop.provided(connectAgent(new Headers({ cookie: shop.cookie }), {
      organizationId: ORGANIZATION, accept: true, oauthQuery: toConnect.search.slice(1),
    }));
    const answered = new URL(decided.url);
    expect(answered.searchParams.get("iss")).toBe(metadata.issuer);
    const code = answered.searchParams.get("code") ?? expect.fail(`consent answered ${decided.url}`);
    const issued = Schema.decodeUnknownSync(Issued)((yield* redeem(shop, { clientId: CIMD_CLIENT, code, verifier })).body);
    expect(issued.refresh_token).toBeDefined();
    expect((yield* raw(shop, issued.access_token)).status).toBe(200);
  }).pipe(Effect.scoped), 30_000);

it.live("every authorization response names the issuer: an allow, a deny and a refused scope", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const { issuer } = yield* issuerOf(shop);
    const clientId = yield* registerAgent(shop);
    const answer = (accept: boolean) => Effect.flatMap(authorize(shop, clientId), ({ toConnect }) =>
      shop.provided(connectAgent(new Headers({ cookie: shop.cookie }), { organizationId: ORGANIZATION, accept, oauthQuery: toConnect.search.slice(1) })));

    const denied = new URL((yield* answer(false)).url);
    expect(Object.fromEntries(denied.searchParams)).toMatchObject({ error: "access_denied", state: "state-1", iss: issuer });
    const allowed = new URL((yield* answer(true)).url);
    expect(Object.fromEntries(allowed.searchParams)).toMatchObject({ code: expect.any(String), state: "state-1", iss: issuer });
    const refused = yield* authorizeAnswer(shop, clientId, REDIRECT, "admin");
    expect(refused.location?.origin).toBe(new URL(REDIRECT).origin);
    expect(Object.fromEntries(refused.location?.searchParams ?? [])).toMatchObject({ error: "invalid_scope", state: "state-1", iss: issuer });
  }).pipe(Effect.scoped), 30_000);

it.live("a metadata document that names another client, or a redirect it doesn't list, is refused", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const impostor = "https://agent.example/oauth/impostor.json";
    documents.set(impostor, { document: clientDocument(CIMD_CLIENT) });
    expect(yield* authorizeAnswer(shop, impostor)).toMatchObject({ status: 400, location: null, body: { error: "invalid_client" } });
    expect(yield* storedClients(shop, impostor)).toEqual([]);

    documents.set(CIMD_CLIENT, { document: clientDocument(CIMD_CLIENT) });
    const elsewhere = yield* authorizeAnswer(shop, CIMD_CLIENT, "https://attacker.example/callback");
    expect(elsewhere.location?.origin).toBe(origin);
    expect(elsewhere.location?.searchParams.get("error")).toBe("invalid_redirect");
  }).pipe(Effect.scoped), 30_000);

it.live("an agent whose document is served no-store connects on the last metadata fetch its origin has left this minute", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    for (const n of Array.from({ length: 29 }, (_, i) => i)) {
      const other = `https://agent.example/oauth/other-${n}.json`;
      documents.set(other, { document: clientDocument(other) });
      expect((yield* authorizeAnswer(shop, other)).location?.pathname).toBe("/connect");
    }
    documents.set(CIMD_CLIENT, { document: clientDocument(CIMD_CLIENT), cacheControl: "no-store" });
    expect((yield* authorizeAnswer(shop, CIMD_CLIENT, REDIRECT, "ployz")).location?.pathname).toBe("/connect");
  }).pipe(Effect.scoped), 30_000);

it.live("a metadata document past the size limit is refused at once, not when the fetch times out", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    documents.set(CIMD_CLIENT, { document: clientDocument(CIMD_CLIENT), endless: true });
    const started = Date.now();
    expect(yield* authorizeAnswer(shop, CIMD_CLIENT, REDIRECT, "ployz")).toMatchObject({ status: 400, body: { error: "invalid_client" } });
    expect(Date.now() - started).toBeLessThan(2_000);
  }).pipe(Effect.scoped), 30_000);

for (const cacheControl of [undefined, "no-store"]) {
  it.live(`an agent named by its metadata document (${cacheControl ?? "cacheable"}) that asks only for ployz gets a refresh token on its first connect`, () =>
    Effect.gen(function* () {
      const shop = yield* shopCloud();
      documents.set(CIMD_CLIENT, { document: clientDocument(CIMD_CLIENT), cacheControl });
      const { toConnect, verifier } = yield* authorize(shop, CIMD_CLIENT, MCP, "ployz");
      expect(fetchedDocuments).toEqual([CIMD_CLIENT]);
      const decided = yield* shop.provided(connectAgent(new Headers({ cookie: shop.cookie }), {
        organizationId: ORGANIZATION, accept: true, oauthQuery: toConnect.search.slice(1),
      }));
      const code = new URL(decided.url).searchParams.get("code") ?? expect.fail(`consent answered ${decided.url}`);
      const issued = Schema.decodeUnknownSync(Issued)((yield* redeem(shop, { clientId: CIMD_CLIENT, code, verifier })).body);
      const renewed = yield* refresh(shop, CIMD_CLIENT, issued.refresh_token ?? expect.fail("connect issued no refresh token"));
      expect(renewed.status).toBe(200);
    }).pipe(Effect.scoped), 30_000);
}

it.live("a metadata document on a private, link-local or loopback address is never fetched", () =>
  Effect.gen(function* () {
    const shop = yield* shopCloud();
    const lookup = vi.spyOn(dns.promises, "lookup").mockResolvedValue([{ address: "10.0.0.7", family: 4 }] as never);
    syncBuiltinESMExports();
    yield* Effect.addFinalizer(() => Effect.sync(() => { lookup.mockRestore(); syncBuiltinESMExports(); }));
    for (const clientId of ["https://169.254.169.254/client.json", "https://127.0.0.1/client.json", "https://internal.agent.example/client.json"]) {
      expect(yield* authorizeAnswer(shop, clientId), clientId).toMatchObject({ status: 400, location: null, body: { error: "invalid_client" } });
      expect(yield* storedClients(shop, clientId)).toEqual([]);
    }
    expect(lookup).toHaveBeenCalledOnce();
  }).pipe(Effect.scoped), 30_000);
