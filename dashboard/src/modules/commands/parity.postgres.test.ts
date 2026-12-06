import { it } from "@effect/vitest";
import type { JsonValue } from "@ployz/sdk";
import type { JsonObject } from "#/db/tables";
import { EventType, type StreamChunk } from "@tanstack/ai";
import { eq, sql } from "drizzle-orm";
import { Cause, ConfigProvider, Effect, Exit, Fiber, Layer, Schema } from "effect";
import { expect, vi } from "vitest";
import { asRecord } from "#/lib/json";
import { agentChat } from "#/modules/agent/agent-chat.server";
import { runAsAgent, scriptedAgent } from "#/test/agent-call";
import { manifest } from "#/modules/commands/commands.server";
import { COMMANDS } from "#/modules/commands/registry.server";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { type Caller, READ_GRANT } from "#/modules/identity/actor";
import { mintOrganizationTokenUnchecked } from "#/modules/identity/organization-token.server";
import { session, user } from "#/modules/identity/tables";
import { invitation, member, organization } from "#/modules/organization/tables";
import { createInvite } from "#/modules/organization/invitation.server";
import { organizationServerUpgrades } from "#/modules/server-upgrade/tables";
import { uptimeCheck } from "#/modules/uptime/tables";
import { handleRunRequest } from "#/routes/api/cli/-handlers";
import { Auth, AuthLive } from "#/modules/identity/auth.server";
import { Database } from "#/server/database.server";
import { encodePublicError, statusForPublicError } from "#/server/public-error";
import { holdProduction, hostedPolar } from "#/test/billing";
import { seedStoreOrganization, storeTestCloudWith } from "#/test/store-cloud";
import { PERSON_ONLY_REFUSAL } from "#/modules/policy/decide";
import { orgRename } from "#/modules/organization/organization.commands.server";
import { AGENT_HEADER } from "@ployz/sdk/cloud-contract";

const ORGANIZATION = "00000000-0000-4000-8000-00000000c301";
const PROJECT = "00000000-0000-4000-8000-00000000c302";
const ENVIRONMENT = "00000000-0000-4000-8000-00000000c303";
const SERVICE = "00000000-0000-4000-8000-00000000c304";
const STAGING = "00000000-0000-4000-8000-00000000c305";
const STAGING_SERVICE = "00000000-0000-4000-8000-00000000c306";
const PREVIEW = "00000000-0000-4000-8000-00000000c307";
const SERVES_500 = JSON.stringify({
  quorum: { oneRegion: { probes: 2, spacingMs: 30000 } },
  observations: [{ region: "eu-west", kind: "routine", verdict: "fail", status: 500, failedPhase: null, error: null, remoteIp: null, at: "2026-10-12T00:00:00.000Z" }],
});

/** A tool result as the model reads it: a command's outcome, or the agent's word that no such tool exists. */
const Heard = Schema.fromJsonString(Schema.Union([
  Schema.Struct({ ok: Schema.Boolean, value: Schema.optional(Schema.Unknown), refusal: Schema.optional(Schema.Record(Schema.String, Schema.Unknown)) }),
  Schema.Struct({ error: Schema.String }),
]));

/**
 * Shop with Service web answering its uptime check with 500 and an incident open, Ada in her
 * sidebar, and an Organization Token of hers for the route. `route` and `sidebar` call one command the way `ployz` and
 * the agent do; `rows` is everything a published command can change. `checker` answers each probe request the way the
 * uptime checker does, with a triggered 500 from eu-west.
 */
const parity = Effect.fn(function* (billing?: "free" | "production", env: Readonly<Record<string, string>> = {}) {
  const stub = ConfigProvider.layer(ConfigProvider.fromEnv({ env: { PLOYZ_AGENT_STUB: "1" } }));
  const services = yield* storeTestCloudWith(Layer.merge(AuthLive, stub), { env, ...(billing !== undefined && { polar: hostedPolar }) });
  const provided = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services));
  const userId = yield* provided(seedStoreOrganization(ORGANIZATION));
  if (billing === "production") yield* provided(holdProduction(ORGANIZATION));
  const caller: Caller = { userId, organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: "session-1" }, role: "owner", support: null, via: "dashboard" };
  const { secret } = yield* provided(mintOrganizationTokenUnchecked({ organizationId: ORGANIZATION, userId, name: "parity", kind: "cli", expiresAt: new Date(Date.now() + 86_400_000) }));
  // A person's own `ployz` login, an owner of the Organization, which a change Cloud asks about is sent from; an
  // Organization Token is never asked.
  const login = yield* provided(Effect.gen(function* () {
    const auth = yield* Auth;
    const response = yield* auth.handler(new Request("http://localhost:3000/api/auth/sign-up/email", {
      method: "POST",
      headers: { "content-type": "application/json", "user-agent": "ployz-cli/0.0.0" },
      body: JSON.stringify({ email: "owner@example.test", name: "Owner", password: "correct-horse-battery-staple" }),
    }));
    const token = response.headers.get("set-auth-token") ?? expect.fail("no session token");
    const { drizzle } = yield* Database;
    const [owner] = yield* drizzle.select({ id: user.id }).from(user).where(eq(user.email, "owner@example.test"));
    const ownerId = owner?.id ?? expect.fail("no owner");
    yield* drizzle.insert(member).values({ userId: ownerId, organizationId: ORGANIZATION, role: "owner" });
    yield* drizzle.update(session).set({ activeOrganizationId: ORGANIZATION, activeOrganizationSlug: "shop" }).where(eq(session.userId, ownerId));
    return token;
  }));
  const store = yield* provided(cloudStore);
  const here = { project: null, environment: null };
  yield* Effect.promise(() => store.write(ORGANIZATION, { command: "create_project", id: PROJECT, name: "shop", default_environment: ENVIRONMENT }));
  yield* Effect.promise(() => store.write(ORGANIZATION, { command: "create_service", id: SERVICE, environment: here, name: "web", image: "nginx:1" }));
  const execute = (statement: ReturnType<typeof sql>) => provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.execute(statement);
  }));
  const failed = (at: ReturnType<typeof sql>, kind: string) => sql`
    select id, organization_id, 'eu-west', ${at}, ${kind}, 0, 'fail', 500, 'none', '', '', 1, 2, 3, 40, 46, 'agent-1'`;
  const resultColumns = sql`(check_id, organization_id, region, scheduled_at, kind, start_lag_ms, verdict, status, failed_phase, error,
    detail, dns_ms, connect_ms, tls_ms, ttfb_ms, total_ms, agent)`;
  yield* execute(sql`insert into uptime_check (organization_id, name, url, environment_id, service_id)
    values (${ORGANIZATION}, 'web', 'https://web.shop.test/', ${ENVIRONMENT}, ${SERVICE})`);
  yield* execute(sql`insert into uptime_result ${resultColumns} ${failed(sql`date_trunc('seconds', now()) - interval '2 minutes'`, "routine")} from uptime_check`);
  yield* execute(sql`insert into uptime_incident (id, organization_id, check_id, check_revision, opened_at, opened_by)
    select gen_random_uuid(), organization_id, id, 1, date_trunc('seconds', now()) - interval '2 minutes', ${SERVES_500} from uptime_check`);
  yield* execute(sql`insert into organization_cluster_domain (organization_id, endpoint, name, encrypted_token, reserved_at, lease_renewed_at, traffic, checked_at)
    values (${ORGANIZATION}, 'https://dns.test/', 'shop.ployz.app', '{}', now(), now(), ${JSON.stringify({ kind: "probed", unreachable: [{ machineId: "m1", address: "203.0.113.1" }] })}, now())`);
  const answer = provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    return yield* drizzle.execute(sql`
    with asked as (
      update uptime_check set probe_answered_at = date_trunc('milliseconds', probe_requested_at)
      where probe_requested_at is not null and (probe_answered_at is null or probe_answered_at < date_trunc('milliseconds', probe_requested_at))
      returning id, organization_id, date_trunc('milliseconds', probe_requested_at) as at)
    insert into uptime_result ${resultColumns} ${failed(sql`at`, "triggered")} from asked returning check_id`, "objects");
  })).pipe(Effect.orDie);
  const checker = Effect.tryPromise((signal) => vi.waitFor(async () => {
    if (!signal.aborted) expect(await Effect.runPromise(answer)).not.toHaveLength(0);
  }, { timeout: 10_000 })).pipe(Effect.ignore, Effect.forever);

  const route = (name: string, input: JsonValue, yours?: { readonly approval?: string; readonly token?: string; readonly agent?: true }) => Effect.gen(function* () {
    const request = new Request(`http://localhost:3000/api/cli/run/${name}`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${yours?.token ?? (yours === undefined ? secret : login)}`,
        "content-type": "application/json",
        ...(yours?.approval !== undefined && { "x-ployz-approval": yours.approval }),
        ...(yours?.agent && { [AGENT_HEADER]: "1" }),
      },
      body: JSON.stringify({ input }),
    });
    const exit = yield* Effect.exit(provided(handleRunRequest(request, name)));
    if (Exit.isFailure(exit)) {
      const error = encodePublicError(Cause.squash(exit.cause));
      return { status: statusForPublicError(error), body: error };
    }
    const body: unknown = yield* Effect.promise(() => exit.value.json());
    return { status: exit.value.status, body };
  });

  let runs = 0;
  const converse = (model: ReturnType<typeof scriptedAgent>) => provided(agentChat(caller, {
    messages: [{ role: "user", content: "go" }], threadId: `thread-${++runs}`, runId: `run-${runs}`, forwardedProps: {},
  }, model)).pipe(Effect.flatMap((stream) => Effect.promise(async () => {
    const chunks: StreamChunk[] = [];
    for await (const chunk of stream) chunks.push(chunk);
    return chunks;
  })));

  const sidebar = (name: string, input: JsonValue) => Effect.gen(function* () {
    const model = scriptedAgent();
    model.setResponses([{ toolCalls: [{ name, input }] }, { text: "Done." }]);
    const chunks = yield* converse(model);
    const [heard, ...more] = chunks.flatMap((chunk) => chunk.type === EventType.TOOL_CALL_RESULT ? [chunk.content] : []);
    expect(more).toEqual([]);
    return Schema.decodeUnknownSync(Heard)(heard ?? expect.fail(`${name} produced no tool result`));
  });

  const listed = Effect.gen(function* () {
    const model = scriptedAgent();
    let tools: ReadonlyArray<{ name: string; inputSchema?: unknown }> = [];
    model.setResponses([({ request }) => {
      tools = request.tools ?? [];
      return { text: "Nothing to do." };
    }]);
    yield* converse(model);
    return new Map(tools.map((tool) => [tool.name, tool.inputSchema]));
  });

  const rows = provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const upgrades = yield* drizzle.select({ channel: organizationServerUpgrades.channel, automatic: organizationServerUpgrades.automatic })
      .from(organizationServerUpgrades).where(eq(organizationServerUpgrades.organizationId, ORGANIZATION));
    const checks = yield* drizzle.select({ url: uptimeCheck.url, interval: uptimeCheck.intervalSeconds, timeout: uptimeCheck.timeoutMs, enabled: uptimeCheck.enabled })
      .from(uptimeCheck).where(eq(uptimeCheck.organizationId, ORGANIZATION));
    return { upgrades, checks };
  }));

  const probesAsked = provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const asked = yield* drizzle.select({ at: uptimeCheck.probeRequestedAt }).from(uptimeCheck).where(eq(uptimeCheck.organizationId, ORGANIZATION));
    return asked.filter(({ at }) => at !== null).length;
  }));

  const restore = (to: Effect.Success<typeof rows>) => provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.delete(organizationServerUpgrades).where(eq(organizationServerUpgrades.organizationId, ORGANIZATION));
    if (to.upgrades.length > 0) yield* drizzle.insert(organizationServerUpgrades).values(to.upgrades.map((row) => ({ organizationId: ORGANIZATION, ...row })));
  }));

  const team = provided(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const members = yield* drizzle.select({ userId: member.userId, role: member.role }).from(member).where(eq(member.organizationId, ORGANIZATION));
    const invites = yield* drizzle.select({ email: invitation.email, status: invitation.status }).from(invitation).where(eq(invitation.organizationId, ORGANIZATION));
    return { members, invites };
  }));

  return { route, sidebar, converse, listed, rows, probesAsked, team, provided, restore, checker, userId };
});

const withoutIntent = (schema: JsonObject | null): JsonObject | null => {
  if (schema === null) return null;
  const { intent: _intent, ...properties } = asRecord(schema["properties"]) ?? {};
  const rest: JsonObject = { ...schema, properties };
  if (Array.isArray(schema["required"])) rest["required"] = schema["required"].filter((name) => name !== "intent");
  return rest;
};

it.live("lists each agent command in the sidebar with the manifest's input schema, so the agent never calls a command with a different input than ployz", () =>
  Effect.gen(function* () {
    const { listed } = yield* parity();
    const tools = yield* listed;
    const served = new Map(manifest().commands.map((entry) => [entry["name"], entry["input"]]));
    for (const command of COMMANDS) {
      expect(tools.has(command.name), command.name).toBe(command.agents);
      // The agent's tools add `intent`; everything else is the command's own input.
      if (command.agents) expect(withoutIntent(asRecord(tools.get(command.name))), command.name).toEqual(served.get(command.name));
    }
  }));

it.live("gives the same answer and leaves the same rows through ployz and the sidebar, so the agent and the CLI never disagree about one command", () =>
  Effect.gen(function* () {
    const { route, sidebar, rows, restore } = yield* parity();
    const fixtures: ReadonlyArray<readonly [string, JsonValue]> = [
      ["org_members", {}],
      ["uptime", { service: "web", from: new Date(Date.now() - 3_600_000).toISOString(), to: new Date().toISOString() }],
      ["cluster_show", {}],
    ];
    const asked = ["cluster_rename", "org_member_role", "org_member_remove", "web_traffic_use", "private_access_use"];
    const gated = ["analytics"];
    expect([...fixtures.map(([name]) => name), ...asked, ...gated].sort()).toEqual(COMMANDS.filter((command) => command.agents).map((command) => command.name).sort());
    for (const [name, input] of fixtures) {
      const before = yield* rows;
      const viaRoute = yield* route(name, input);
      const afterRoute = yield* rows;
      yield* restore(before);
      expect(yield* rows, `${name} restored`).toEqual(before);
      const viaSidebar = yield* sidebar(name, input);
      expect(viaRoute.status, name).toBe(200);
      expect(viaSidebar, name).toEqual({ ok: true, value: asRecord(viaRoute.body)?.["output"] });
      expect(yield* rows, name).toEqual(afterRoute);
    }
  }));

it.live("changes a role, removes a member or revokes an invite through ployz once its person says yes, and holds the sidebar's for a person, so the agent never changes the team alone", () =>
  Effect.gen(function* () {
    const { route, converse, team, provided, userId } = yield* parity();
    yield* provided(createInvite(ORGANIZATION, userId, { email: "cy@example.test", role: "member" }));
    const bob = yield* provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      const [person] = yield* drizzle.insert(user).values({ email: "bob@example.test", name: "Bob" }).returning();
      const id = person?.id ?? expect.fail("no person");
      yield* drizzle.insert(member).values({ userId: id, organizationId: ORGANIZATION, role: "member" });
      return id;
    }));
    const before = yield* team;
    const writes: ReadonlyArray<readonly [string, JsonValue, (now: typeof before) => void]> = [
      ["org_member_role", { member: "Bob", role: "admin" }, (now) => expect(now.members).toContainEqual({ userId: bob, role: "admin" })],
      ["org_member_remove", { member: "Bob" }, (now) => expect(now.members.map((row) => row.userId)).not.toContain(bob)],
      ["org_member_remove", { invite: "cy@example.test" }, (now) => expect(now.invites).toContainEqual({ email: "cy@example.test", status: "revoked" })],
    ];
    for (const [name, input] of writes) {
      const model = scriptedAgent();
      model.setResponses([{ toolCalls: [{ name, input }] }, { text: "Done." }]);
      const chunks = yield* converse(model);
      const asking = chunks.flatMap((chunk) =>
        chunk.type === EventType.RUN_FINISHED && chunk.outcome?.type === "interrupt" ? chunk.outcome.interrupts : []);
      expect(asking, name).toEqual([]);
      expect(JSON.stringify(chunks), name).toContain("Waiting for approval");
      expect(yield* team, name).toEqual(before);
    }
    for (const [name, input, changed] of writes) {
      // A person's own `ployz` asks them, then sends it again with the digest Cloud named.
      const asked = yield* route(name, input, {});
      const details = asRecord(asRecord(asRecord(asked.body)?.["error"])?.["details"]);
      expect(details?.["who"], `${name}: ${JSON.stringify(asked)}`).toBe("you");
      const viaRoute = yield* route(name, input, { approval: String(details?.["approval"]) });
      expect(viaRoute.status, name).toBe(200);
      changed(yield* team);
    }
  }));

it.live("refuses a bad input the same way through ployz and the sidebar, naming the field, what fits it and that nothing was written, as Store tools refuse", () =>
  Effect.gen(function* () {
    const { route, sidebar, rows } = yield* parity();
    const before = yield* rows;
    const viaRoute = yield* route("org_member_role", { member: "Bob", role: "boss" });
    const viaSidebar = yield* sidebar("org_member_role", { member: "Bob", role: "boss" });
    expect(viaRoute.status).toBe(422);
    const error = asRecord(asRecord(viaRoute.body)?.["error"]);
    expect(error).toMatchObject({ code: "invalid_argument", field: "role", expected: { enum: ["owner", "admin", "member"] }, writes: "none" });
    const { details: _details, ...told } = error ?? {};
    expect(viaSidebar).toEqual({ ok: false, refusal: { ...told, next: [], retry: { tool: "org_member_role", input: { member: "Bob", role: "boss" } } } });
    expect(yield* rows).toEqual(before);
  }));

it.live("refuses an input a command doesn't take and a Service it can't find, saying nothing was written", () =>
  Effect.gen(function* () {
    const { route, sidebar } = yield* parity();
    const secret = "ghp_s3cr3tTokenThatMustNotEcho";
    const viaRoute = (yield* route("org_member_role", { member: "Ada", role: "admin", [secret]: true })).body;
    const unknown = asRecord(asRecord(viaRoute)?.["error"]);
    expect(unknown).toMatchObject({ code: "invalid_argument", message: "This command takes only member, role.", expected: { properties: { member: {}, role: {} }, additionalProperties: false }, writes: "none" });
    expect(unknown).not.toHaveProperty("field");
    expect(JSON.stringify(viaRoute)).not.toContain(secret);
    const viaSidebar = yield* sidebar("org_member_role", { member: "Ada", role: "admin", [secret]: true });
    expect(viaSidebar).toMatchObject({ ok: false, refusal: { code: "invalid_argument", writes: "none", retry: { tool: "org_member_role", input: { member: "Ada", role: "admin" } } } });
    expect(JSON.stringify(viaSidebar)).not.toContain(secret);
    expect(yield* sidebar("uptime", { project: "shop", service: "nope" })).toMatchObject({ ok: false, refusal: { writes: "none", retry: { tool: "uptime" } } });
  }));

it.live("an agent's role change waits for a person, and changes nothing until one approves", () =>
  Effect.gen(function* () {
    const { provided, team, userId } = yield* parity();
    const bob = yield* provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      const [person] = yield* drizzle.insert(user).values({ email: "bob@example.test", name: "Bob" }).returning();
      const id = person?.id ?? expect.fail("no person");
      yield* drizzle.insert(member).values({ userId: id, organizationId: ORGANIZATION, role: "owner" });
      return id;
    }));
    const roleOf = Effect.map(team, ({ members }) => members.find((row) => row.userId === bob)?.role);
    const agent = { userId, organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: "session-1" }, role: "owner", support: null, via: "agent" } as const;
    const input = { member: "bob@example.test", role: "member" };

    const asked = yield* provided(runAsAgent(agent, { tool: "org_member_role", input, key: "demote-ask", page: { at: "organization" } }));
    expect(asked).toMatchObject({ outcome: { ok: true, value: { status: "presented" } } });
    expect(yield* roleOf).toBe("owner");
  }));

it.live("a sidebar call that names an approval in its input does not pass the gate", () =>
  Effect.gen(function* () {
    const { sidebar } = yield* parity();
    const heard = yield* sidebar("org_member_role", { member: "ada@example.test", role: "admin", approval: "00000000-0000-4000-8000-0000000000aa" });
    expect(heard).toMatchObject({ ok: false, refusal: { code: "invalid_argument", writes: "none" } });
    expect(JSON.stringify(heard)).not.toContain("Only an owner or admin");
  }));

it.live("shows a Service's 500s and open incident by name over a short range or a long one, so an agent diagnosing it hears what the check got back", () =>
  Effect.gen(function* () {
    const { route, sidebar } = yield* parity();
    const shown = yield* route("uptime", { service: "web" });
    expect(shown).toMatchObject({
      status: 200,
      body: { output: {
        service: "web",
        url: "https://web.shop.test/",
        status: "unreachable",
        uptime: "0%",
        regions: [{ region: "eu-west", latest: { kind: "routine", verdict: "fail", answer: "500" } }],
        incidents: [{ closed_at: null, cause: "500", observations: [{ region: "eu-west", verdict: "fail", answer: "500" }] }],
      } },
    });
    const week = yield* route("uptime", { service: "web", from: "7d" });
    expect(week).toMatchObject({
      status: 200,
      body: { output: { regions: [{ region: "eu-west", latest: { kind: "routine", verdict: "fail", answer: "500" } }] } },
    });
    const missing = yield* route("uptime", { service: "api" });
    expect(missing).toMatchObject({ body: { error: { code: "not_found" } } });
    const all = yield* route("uptime", {});
    expect(all).toMatchObject({
      status: 200,
      body: { output: { service: null, services: [{ service: "web", status: "unreachable", url: "https://web.shop.test/", uptime: "0%", incident: { cause: "500" } }] } },
    });
    expect(yield* sidebar("uptime", {})).toEqual({ ok: true, value: asRecord(all.body)?.["output"] });
  }));

it.live("checks a Service now through ployz and the sidebar alike, returns the round the checker answered, and changes no setting", () =>
  Effect.gen(function* () {
    const { route, sidebar, rows, checker } = yield* parity();
    const before = yield* rows;
    const answering = yield* Effect.forkChild(checker);
    const viaRoute = yield* route("uptime", { service: "web", check: true });
    const viaSidebar = yield* sidebar("uptime", { service: "web", check: true });
    yield* Fiber.interrupt(answering);
    const round = { service: "web", url: "https://web.shop.test/", status: "unreachable", answered: true,
      results: [{ region: "eu-west", kind: "triggered", verdict: "fail", answer: "500", ms: 46 }] };
    expect(viaRoute).toMatchObject({ status: 200, body: { output: round } });
    expect(asRecord(viaRoute.body)?.["message"]).toBeUndefined();
    expect(viaSidebar).toMatchObject({ ok: true, value: round });
    expect(yield* rows).toEqual(before);
    expect(yield* route("uptime", { check: true })).toMatchObject({ body: { error: { code: "invalid_argument" } } });
  }), 15_000);

it.live("says why the Cluster Domain needs attention through ployz and the sidebar alike, worded as the dashboard words it", () =>
  Effect.gen(function* () {
    const { route, sidebar, provided } = yield* parity();
    const shown = yield* route("cluster_show", {});
    expect(shown.status).toBe(200);
    expect(asRecord(asRecord(shown.body)?.["output"])?.["domain"]).toMatchObject({
      domain: "shop.ployz.app",
      state: "needs_attention",
      hint: "Traffic can’t reach 203.0.113.1. Open port 80 in the Server’s firewall (for example ufw allow 80/tcp).",
      checking: false,
    });
    expect(yield* sidebar("cluster_show", {})).toEqual({ ok: true, value: asRecord(shown.body)?.["output"] });

    yield* provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.execute(sql`insert into organization_cloudflare_ingress (organization_id, zone, tunnel_id, tunnel_name, state)
        values (${ORGANIZATION}, 'example.com', 'tunnel-1', 'shop', 'active')`);
    }));
    const tunneled = { domain: null, state: null, hint: "Web traffic goes through Cloudflare, so generated addresses live under example.com instead.", checked_at: null, checking: false };
    const checked = asRecord((yield* route("cluster_show", { check: true })).body)?.["output"];
    expect(asRecord(checked)?.["domain"]).toEqual(tunneled);
    expect(yield* sidebar("cluster_show", {})).toEqual({ ok: true, value: checked });
  }));

it.live("refuses every kind of uptime read and check to a hosted Organization without Production through ployz and the sidebar alike, and asks the checker for nothing", () =>
  Effect.gen(function* () {
    const { route, sidebar, probesAsked } = yield* parity("free");
    const refusal = { code: "needs_production", message: expect.stringContaining("Production") };
    const inputs: JsonValue[] = [{ service: "web" }, { service: "web", check: true }, {}];
    for (const input of inputs) {
      expect(yield* route("uptime", input), JSON.stringify(input)).toMatchObject({ body: { error: refusal } });
      expect(yield* sidebar("uptime", input), JSON.stringify(input)).toMatchObject({ ok: false, refusal });
    }
    expect(yield* probesAsked).toBe(0);
  }));

it.live("shows uptime to a hosted Organization with Production through ployz and the sidebar alike", () =>
  Effect.gen(function* () {
    const { route, sidebar } = yield* parity("production");
    const shown = yield* route("uptime", { service: "web" });
    expect(shown).toMatchObject({ status: 200, body: { output: { service: "web", status: "unreachable" } } });
    expect(yield* sidebar("uptime", { service: "web" })).toMatchObject({ ok: true, value: { service: "web", status: "unreachable" } });
  }));

it.live("shows a token held to staging the uptime of staging and refuses it production's, whether it lists, shows or checks", () =>
  Effect.gen(function* () {
    const { route, provided, probesAsked, userId } = yield* parity();
    const store = yield* provided(cloudStore);
    yield* Effect.promise(async () => {
      await store.write(ORGANIZATION, { command: "create_environment", id: STAGING, project: "shop", name: "staging" });
      await store.write(ORGANIZATION, { command: "create_service", id: STAGING_SERVICE, environment: { project: "shop", environment: "staging" }, name: "api", image: "nginx:1" });
    });
    yield* provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      yield* drizzle.execute(sql`insert into uptime_check (organization_id, name, url, environment_id, service_id)
        values (${ORGANIZATION}, 'api', 'https://api.shop.test/', ${STAGING}, ${STAGING_SERVICE})`);
    }));
    const { secret } = yield* provided(mintOrganizationTokenUnchecked({
      organizationId: ORGANIZATION, userId, name: "staging", kind: "cli", expiresAt: new Date(Date.now() + 86_400_000),
      grant: { ...READ_GRANT, environment: STAGING },
    }));
    const held = { token: secret };
    yield* Effect.promise(() => store.write(ORGANIZATION, { command: "create_environment", id: PREVIEW, project: "shop", name: "preview" }));
    expect(yield* route("uptime", { environment: "preview" })).toMatchObject({
      status: 200,
      body: { output: { services: [] }, message: "No Service in this Environment has an uptime check yet. Add a domain to a Service to check it." },
    });
    expect(yield* route("uptime", { environment: "staging" }, held)).toMatchObject({ status: 200, body: { output: { services: [{ service: "api", url: "https://api.shop.test/" }] } } });
    expect(yield* route("uptime", { service: "api", environment: "staging" }, held)).toMatchObject({ status: 200, body: { output: { service: "api" } } });
    const inputs: JsonValue[] = [{}, { service: "web" }, { service: "web", check: true }];
    for (const input of inputs) {
      expect(yield* route("uptime", input, held), JSON.stringify(input)).toMatchObject({ status: 403, body: { error: { code: "forbidden" } } });
    }
    expect(yield* probesAsked).toBe(0);
  }));

it.live("runs the Organization and account commands for a person's own ployz login, and refuses a token or an agent before changing anything", () =>
  Effect.gen(function* () {
    const { route, provided } = yield* parity();
    const somebody = "00000000-0000-4000-8000-00000000c3ff";
    const personOnly: ReadonlyArray<readonly [string, JsonValue]> = [
      ["org_rename", { name: "Shop Inc" }],
      ["org_token_ls", {}],
      ["org_token_rm", { token: somebody }],
      ["account_notifications", { crashes: "none" }],
      ["account_session_ls", {}],
      ["account_session_rm", { session: somebody }],
      ["account_agent_ls", {}],
      ["account_agent_rm", { agent: somebody }],
    ];
    const refusal = { error: { code: "forbidden", message: PERSON_ONLY_REFUSAL } };
    for (const [name, input] of personOnly) {
      expect(yield* route(name, input), `${name} with a CI key`).toMatchObject({ status: 403, body: refusal });
      expect(yield* route(name, input, { agent: true }), `${name} from an agent`).toMatchObject({ status: 403, body: refusal });
    }
    const named = provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      const [row] = yield* drizzle.select({ name: organization.name }).from(organization).where(eq(organization.id, ORGANIZATION));
      return row?.name;
    }));
    const before = yield* named;
    expect(before).not.toBe("Shop Inc");

    expect(yield* route("org_rename", { name: "Shop Inc" }, {})).toMatchObject({ status: 200, body: { output: { name: "Shop Inc" } } });
    expect(yield* named).toBe("Shop Inc");

    const tokens = asRecord((yield* route("org_token_ls", {}, {})).body)?.["output"];
    const ci = (Array.isArray(tokens) ? tokens : []).map(asRecord).find((row) => row?.["name"] === "parity");
    expect(ci).toMatchObject({ owner: "Ada", expired: false });
    expect(yield* route("org_token_rm", { token: String(ci?.["id"]) }, {})).toMatchObject({ status: 200 });
    expect((yield* route("org_token_ls", {}, {})).body).toMatchObject({ output: [] });
    expect((yield* route("org_members", {})).status, "the revoked CI key").toBe(401);

    const sessions = asRecord((yield* route("account_session_ls", {}, {})).body)?.["output"];
    expect(sessions).toMatchObject([{ device: "Ployz CLI 0.0.0", this_device: true }]);
    const own = String(asRecord(Array.isArray(sessions) ? sessions[0] ?? null : null)?.["id"]);
    expect(yield* route("account_session_rm", { session: own }, {})).toMatchObject({ body: { error: { code: "invalid_argument" } } });
    expect(yield* route("account_session_rm", { session: somebody }, {})).toMatchObject({ body: { error: { code: "not_found" } } });
    expect((yield* route("account_session_ls", {}, {})).status, "this device is still signed in").toBe(200);
  }));

it.live("refuses to rename the Organization for a member without org:settings, and keeps its name", () =>
  Effect.gen(function* () {
    const { provided, userId } = yield* parity();
    const member: Caller = { userId, organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: "session-1" }, role: "member", support: null, via: "cli" };
    const ran = yield* provided(orgRename.invoke(member, { name: "Taken over" }, { approved: null, key: null }));
    expect(ran).toMatchObject({ ok: false, refusal: { code: "forbidden" } });
    const [row] = yield* provided(Effect.gen(function* () {
      const { drizzle } = yield* Database;
      return yield* drizzle.select({ name: organization.name }).from(organization).where(eq(organization.id, ORGANIZATION));
    }));
    expect(row?.name).not.toBe("Taken over");
  }));

const NEVER_READ_CLICKHOUSE_URL = "http://127.0.0.1:1";

const CLOSED_ANALYTICS = [
  { on: "a self-hosted Cloud with analytics off", billing: undefined, env: {}, code: "analytics_off", words: "Analytics is off. Set ANALYTICS_ENABLED=true" },
  { on: "a hosted Organization without Production", billing: "free", env: {}, code: "needs_production", words: "Analytics is part of Production." },
  { on: "a Cloud with no ClickHouse", billing: undefined, env: { ANALYTICS_ENABLED: "true" }, code: "no_clickhouse", words: "Analytics needs ClickHouse." },
  { on: "an Environment with analytics off", billing: undefined, env: { ANALYTICS_ENABLED: "true", OBSERVE_CLICKHOUSE_URL: NEVER_READ_CLICKHOUSE_URL }, code: "site_off", words: "Analytics are off for this site." },
] as const;

for (const { on, billing, env, code, words } of CLOSED_ANALYTICS) {
  it.live(`refuses every analytics view on ${on} in the words the Analytics page uses, through ployz and the sidebar alike`, () =>
    Effect.gen(function* () {
      const { route, sidebar } = yield* parity(billing, env);
      const refusal = { code, message: expect.stringContaining(words), writes: "none" };
      for (const view of ["web", "api", "errors", "goals"]) {
        expect(yield* route("analytics", { mode: view }), view).toMatchObject({ body: { error: refusal } });
      }
      expect(yield* sidebar("analytics", { mode: "errors" })).toMatchObject({ ok: false, refusal });
    }));
}

it.live("turns analytics on and adds and deletes a goal through ployz, and the goals view shows what the page shows", () =>
  Effect.gen(function* () {
    const { route, sidebar } = yield* parity(undefined, { ANALYTICS_ENABLED: "true", OBSERVE_CLICKHOUSE_URL: NEVER_READ_CLICKHOUSE_URL });
    expect(yield* route("analytics_on", { timezone: "Europe/Berlin" })).toMatchObject({ status: 200, body: { output: { project: "shop", environment: "production" } } });
    expect(yield* route("analytics_goal_add", { name: "Signed up", path: "/signup*" })).toMatchObject({ status: 200 });
    expect(yield* route("analytics_goal_add", { name: "Again", path: "/signup*" })).toMatchObject({ body: { error: { code: "conflict" } } });
    expect(yield* route("analytics_goal_add", { name: "Spaced", path: "/sign up" })).toMatchObject({ body: { error: { code: "invalid_argument" } } });
    const goal = { name: "Signed up", path: "/signup*", visitors: 0, views: 0, rate: null };
    expect(yield* route("analytics", { mode: "goals" })).toMatchObject({ status: 200, body: { output: { mode: "goals", goals: [goal] } } });
    expect(yield* sidebar("analytics", { mode: "goals" })).toMatchObject({ ok: true, value: { goals: [goal] } });
    expect(yield* route("analytics", { mode: "api", range: "7d" })).toMatchObject({ body: { error: { code: "invalid_argument" } } });
    expect(yield* route("analytics_goal_rm", { goal: "signed up" })).toMatchObject({ status: 200, body: { output: { path: "/signup*" } } });
    expect(yield* route("analytics_goal_rm", { goal: "Signed up" })).toMatchObject({ body: { error: { code: "not_found" } } });
    expect(yield* route("analytics", { mode: "goals" })).toMatchObject({ status: 200, body: { output: { goals: [] } } });
  }));

it.live("refuses a token held to staging the analytics of production", () =>
  Effect.gen(function* () {
    const { route, provided, userId } = yield* parity(undefined, { ANALYTICS_ENABLED: "true", OBSERVE_CLICKHOUSE_URL: NEVER_READ_CLICKHOUSE_URL });
    const store = yield* provided(cloudStore);
    yield* Effect.promise(() => store.write(ORGANIZATION, { command: "create_environment", id: STAGING, project: "shop", name: "staging" }));
    const { secret } = yield* provided(mintOrganizationTokenUnchecked({
      organizationId: ORGANIZATION, userId, name: "staging", kind: "cli", expiresAt: new Date(Date.now() + 86_400_000),
      grant: { ...READ_GRANT, environment: STAGING },
    }));
    expect(yield* route("analytics_on", {})).toMatchObject({ status: 200 });
    for (const view of ["web", "api", "errors", "goals"]) {
      expect(yield* route("analytics", { mode: view }, { token: secret }), view).toMatchObject({ status: 403, body: { error: { code: "forbidden" } } });
    }
    expect(yield* route("analytics", { environment: "staging" }, { token: secret })).toMatchObject({ body: { error: { code: "site_off" } } });
  }));

it.live("lets an agent turn analytics on and add and delete a goal through the analytics tool, and sends the CLI to its own commands", () =>
  Effect.gen(function* () {
    const { route, sidebar } = yield* parity(undefined, { ANALYTICS_ENABLED: "true", OBSERVE_CLICKHOUSE_URL: NEVER_READ_CLICKHOUSE_URL });
    expect(yield* route("analytics", { mode: "on" })).toMatchObject({ body: { error: { code: "invalid_argument", message: expect.stringContaining("ployz analytics on"), writes: "none" } } });
    expect(yield* sidebar("analytics", { mode: "on", timezone: "Europe/Berlin" })).toMatchObject({ ok: true, value: { mode: "on", project: "shop", environment: "production" } });
    expect(yield* sidebar("analytics", { mode: "goal_add", name: "Signed up", path: "/signup*" })).toMatchObject({ ok: true, value: { goal: { name: "Signed up", path: "/signup*" } } });
    expect(yield* sidebar("analytics", { mode: "goal_add", name: "Signed up" })).toMatchObject({ ok: false, refusal: { code: "invalid_argument", writes: "none" } });
    expect(yield* sidebar("analytics", { mode: "goals", name: "Signed up" })).toMatchObject({ ok: false, refusal: { code: "invalid_argument", writes: "none" } });
    expect(yield* sidebar("analytics", { mode: "goals" })).toMatchObject({ ok: true, value: { goals: [{ name: "Signed up", path: "/signup*" }] } });
    expect(yield* sidebar("analytics", { mode: "goal_rm", goal: "/signup*" })).toMatchObject({ ok: true, value: { goal: { name: "Signed up" } } });
    expect(yield* sidebar("analytics", { mode: "goals" })).toMatchObject({ ok: true, value: { goals: [] } });
  }));

it.live("refuses a token held to staging the analytics of production", () =>
  Effect.gen(function* () {
    const { route, provided, userId } = yield* parity(undefined, { ANALYTICS_ENABLED: "true", OBSERVE_CLICKHOUSE_URL: NEVER_READ_CLICKHOUSE_URL });
    const store = yield* provided(cloudStore);
    yield* Effect.promise(() => store.write(ORGANIZATION, { command: "create_environment", id: STAGING, project: "shop", name: "staging" }));
    const { secret } = yield* provided(mintOrganizationTokenUnchecked({
      organizationId: ORGANIZATION, userId, name: "staging", kind: "cli", expiresAt: new Date(Date.now() + 86_400_000),
      grant: { ...READ_GRANT, environment: STAGING },
    }));
    expect(yield* route("analytics_on", {})).toMatchObject({ status: 200 });
    for (const view of ["web", "api", "errors", "goals"]) {
      expect(yield* route("analytics", { view }, { token: secret }), view).toMatchObject({ status: 403, body: { error: { code: "forbidden" } } });
    }
    expect(yield* route("analytics", { environment: "staging" }, { token: secret })).toMatchObject({ body: { error: { code: "site_off" } } });
  }));
