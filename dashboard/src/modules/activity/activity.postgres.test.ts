import { it } from "@effect/vitest";
import { sql } from "drizzle-orm";
import { Effect } from "effect";
import { expect } from "vitest";
import { readActivity } from "#/modules/activity/activity.server";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import type { Caller } from "#/modules/identity/actor";
import { deployAsks } from "#/modules/deploy-asks/tables";
import { crashEvent, healthEvent } from "#/modules/observe-ingest/tables";
import { Database } from "#/server/database.server";
import { machineId } from "#/test/ids";
import { enrollStoreServer, seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000a141";
const PROJECT = "00000000-0000-4000-8000-00000000a142";
const PRODUCTION = "00000000-0000-4000-8000-00000000a143";
const STAGING = "00000000-0000-4000-8000-00000000a144";
const MACHINE = machineId("0");
const owner: Caller = { userId: "user-1", organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: "s" }, role: "owner", support: null, via: "cli" };
const QUERY = { namespace: null, service: null, since: null, before: null, limit: 200 };

const setup = Effect.fn(function* () {
  const services = yield* storeTestCloud();
  const provide = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services));
  yield* provide(seedStoreOrganization(ORGANIZATION, { name: "Acme", slug: "shop" }));
  yield* provide(enrollStoreServer(ORGANIZATION));
  const store = yield* provide(cloudStore);
  yield* Effect.promise(async () => {
    await store.write(ORGANIZATION, { command: "create_project", id: PROJECT, name: "shop", default_environment: PRODUCTION });
    await store.write(ORGANIZATION, { command: "create_environment", id: STAGING, project: "shop", name: "staging" });
  });
  yield* provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`
      insert into config_namespace (organization_id, namespace, environment_id)
      values (${ORGANIZATION}, 'shop-prod', ${PRODUCTION}), (${ORGANIZATION}, 'shop-staging', ${STAGING})`);
    yield* drizzle.execute(sql`update organization_machine set machine_name = 'web-1', created_at = '2026-11-01T00:00:00Z' where organization_id = ${ORGANIZATION}`);
    const row = { organizationId: ORGANIZATION, machineId: MACHINE, serviceId: "c".repeat(32), replica: "1", containerId: "b".repeat(64), deploymentId: null };
    // Three crashes in the same millisecond, so a page boundary falls between rows with one time.
    yield* drizzle.insert(crashEvent).values([
      { ...row, eventId: "c1", serviceName: "shop-prod/web", exitCode: 1, oom: false, occurredAt: new Date("2026-11-02T10:00:00.000Z") },
      { ...row, eventId: "c2", serviceName: "shop-prod/web", exitCode: null, oom: true, occurredAt: new Date("2026-11-02T10:00:00.000Z") },
      { ...row, eventId: "c3", serviceName: "shop-staging/web", exitCode: 137, oom: false, occurredAt: new Date("2026-11-02T10:00:00.000Z") },
    ]);
    yield* drizzle.insert(healthEvent).values({ ...row, eventId: "h1", serviceName: "shop-staging/api", health: "failing", occurredAt: new Date("2026-11-02T11:00:00Z") });
  }).pipe(Effect.orDie));
  return provide;
});

// Catches a token held to one Environment hearing of another's crashes or of Servers, and a page that skips or repeats
// rows that share a time.
it.live("holds a token to its Environment's rows, and pages through rows with one time", () =>
  Effect.gen(function* () {
    const provide = yield* setup();
    const all = yield* provide(readActivity(owner, QUERY));
    expect(all.ok && all.value.events.map(({ kind, text, server, environment, service }) => [kind, text, server, environment, service])).toEqual([
      ["health", "Healthcheck failing", "web-1", "shop/staging", "api"],
      ["crash", expect.any(String), "web-1", expect.any(String), "web"],
      ["crash", expect.any(String), "web-1", expect.any(String), "web"],
      ["crash", expect.any(String), "web-1", expect.any(String), "web"],
      ["server", "Server joined", "web-1", null, null],
    ]);

    const token: Caller = { ...owner, credential: { kind: "token", id: "t", grant: { permissions: null, environment: STAGING }, made: "cli" } };
    const held = yield* provide(readActivity(token, QUERY));
    expect(held.ok && held.value.events.map(({ text, environment }) => [text, environment])).toEqual([
      ["Healthcheck failing", "shop/staging"],
      ["Exited with code 137", "shop/staging"],
    ]);
    const elsewhere = yield* provide(readActivity(token, { ...QUERY, namespace: "shop-prod" }));
    expect(elsewhere.ok).toBe(false);

    const seen: string[] = [];
    let before: string | null = null;
    for (let page = 0; page < 8; page++) {
      const read: Effect.Success<ReturnType<typeof readActivity>> = yield* provide(readActivity(owner, { ...QUERY, before, limit: 1 }));
      if (!read.ok) throw new Error(read.refusal.message);
      seen.push(...read.value.events.map(({ text, environment }) => `${text} ${environment}`));
      before = read.value.next;
      if (before === null) break;
    }
    expect(seen).toEqual(all.ok ? all.value.events.map(({ text, environment }) => `${text} ${environment}`) : []);
  }));

it.live("an agent's changes waiting for a person and a person's discard of them are in Activity, by who did each", () =>
  Effect.gen(function* () {
    const provide = yield* setup();
    const asked = { organizationId: ORGANIZATION, environmentId: PRODUCTION, askedByUserId: null, credentialKind: "oauth" as const, credentialId: "grant", reason: "remote" as const };
    yield* provide(Effect.flatMap(Database, ({ drizzle }) => drizzle.insert(deployAsks).values([
      { ...asked, id: "00000000-0000-4000-8000-00000000a151", client: "Claude", via: "remote_mcp", keys: [], upload: { digest: "sha256:aa", base: null }, createdAt: new Date("2026-11-03T10:00:00Z") },
      {
        ...asked, id: "00000000-0000-4000-8000-00000000a152", client: "Cursor", via: "local_mcp", keys: [{ key: "a", at: 1 }, { key: "b", at: 1 }],
        createdAt: new Date("2026-11-03T09:00:00Z"), settled: "discarded", settledAt: new Date("2026-11-03T11:00:00Z"), settledBy: "Ada",
      },
    ])).pipe(Effect.orDie));
    const read = yield* provide(readActivity(owner, QUERY));
    expect(read.ok && read.value.events.slice(0, 4).map(({ kind, text, actor, staged_by, environment }) => [kind, text, actor, staged_by, environment])).toEqual([
      ["deployment", "2 changes discarded", "Ada", "Cursor", "shop/production"],
      ["deployment", "1 change staged", "Claude · Remote MCP", null, "shop/production"],
      ["deployment", "2 changes staged", "Cursor · Local MCP", null, "shop/production"],
      ["health", "Healthcheck failing", null, null, "shop/staging"],
    ]);
    const token: Caller = { ...owner, credential: { kind: "token", id: "t", grant: { permissions: null, environment: STAGING }, made: "cli" } };
    const held = yield* provide(readActivity(token, QUERY));
    expect(held.ok && held.value.events.map(({ text }) => text)).toEqual(["Healthcheck failing", "Exited with code 137"]);
  }));
