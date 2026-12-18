import { inspect } from "node:util";
import { it } from "@effect/vitest";
import { InngestTestEngine, mockCtx } from "@inngest/test";
import { type Client, type MachineId } from "@ployz/sdk";
import { eq, sql } from "drizzle-orm";
import { Effect, Result } from "effect";
import { Inngest } from "inngest";
import { expect, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { createScheduleAnonymousSweep, createTearDownAnonymousOrganization } from "#/modules/sandbox/teardown.inngest";
import { claimSecretFor, hashClaimSecret } from "#/modules/sandbox/claim-required.server";
import { claimOrganization } from "#/modules/sandbox/claim.server";
import { organizationToken, user } from "#/modules/identity/tables";
import { member, organization } from "#/modules/organization/tables";
import { organizationChangeLog } from "#/collections/change-log/tables";
import { anonymousTeardownRequested } from "#/modules/sandbox/anonymous.events";
import { forgetServers } from "#/modules/machines/forget-servers.server";
import { organizationMachine } from "#/modules/machines/tables";
import { crashEvent, observeIngestCursor } from "#/modules/observe-ingest/tables";
import { makePloyzLayer } from "#/modules/runtime/ployz.server";
import { organizationPairing } from "#/modules/runtime/tables";
import { uptimeCheck, uptimeIncident } from "#/modules/uptime/tables";
import { analyticsSalt, analyticsSite } from "#/modules/web-analytics/tables";
import { Database } from "#/server/database.server";
import { makeInngestEffectRunner } from "#/modules/inngest/run.server";
import { machineId } from "#/test/ids";
import { enrollStoreServer, seedAnonymousStoreOrganization, seedStoreOrganization, storeTestCloudWith } from "#/test/store-cloud";

/** Claims as `userId` through a browser session that isn't stored; nothing here reads which session acts where. */
const claimAs = (userId: string, secret: string) =>
  claimOrganization({ userId, credential: { kind: "session", id: crypto.randomUUID() } }, secret);

const ORGANIZATION = "00000000-0000-4000-8000-0000000a4001";
const OTHER = "00000000-0000-4000-8000-0000000a4002";
const THIRD = "00000000-0000-4000-8000-0000000a4003";
const FOURTH = "00000000-0000-4000-8000-0000000a4004";
const ENVIRONMENT = "00000000-0000-4000-8000-0000000a4011";
const SERVICE = "00000000-0000-4000-8000-0000000a4012";
const CHECK = "00000000-0000-4000-8000-0000000a4014";
const INCIDENT = "00000000-0000-4000-8000-0000000a4015";
const FOUNDER = "0".repeat(32);
const HOUR = 3_600_000;

type Services = Effect.Success<ReturnType<typeof cloud>>;

const cloud = (servers: "answering" | "unreachable" | { answers: boolean } | { connect: () => Promise<Client> }) => Effect.gen(function* () {
  const ployz = makePloyzLayer({
    connect: async () => {
      if (servers !== "answering" && servers !== "unreachable" && "connect" in servers) return servers.connect();
      if (servers === "unreachable" || (servers !== "answering" && !servers.answers)) throw new Error("no route to the Server");
      return asTestDouble<Client>()({ close: async () => undefined });
    },
  });
  return yield* storeTestCloudWith(ployz);
});

/** Organization `ORGANIZATION` with a row in every table teardown clears, so `nothingLeft` proves each one went. */
const seeded = Effect.fn(function* (expiresAt: Date, has: { server?: boolean } = {}) {
  const { userId } = yield* seedAnonymousStoreOrganization(ORGANIZATION, expiresAt);
  const { drizzle } = yield* Database;
  yield* drizzle.insert(analyticsSite).values({ organizationId: ORGANIZATION, environmentId: ENVIRONMENT, enabled: true });
  yield* drizzle.insert(analyticsSalt).values({ organizationId: ORGANIZATION, environmentId: ENVIRONMENT, day: "2026-10-17", salt: Buffer.from("salt") });
  yield* drizzle.insert(uptimeCheck).values({ id: CHECK, organizationId: ORGANIZATION, name: "web", url: "https://web.example.test/", environmentId: ENVIRONMENT, serviceId: SERVICE });
  yield* drizzle.insert(uptimeIncident).values({ id: INCIDENT, organizationId: ORGANIZATION, checkId: CHECK, checkRevision: 1, openedAt: new Date(), openedBy: { status: 503 } });
  yield* drizzle.insert(organizationChangeLog).values({ organizationId: ORGANIZATION, sourceTable: "organization", changedIds: [], deletedIds: [], allRows: true });
  if (has.server) {
    yield* enrollStoreServer(ORGANIZATION);
    yield* drizzle.update(organizationPairing).set({ founderMachineId: FOUNDER as MachineId });
    yield* drizzle.insert(observeIngestCursor).values({ organizationId: ORGANIZATION, machineId: machineId("0"), stream: "salts", seq: 1n });
    yield* drizzle.insert(crashEvent).values({
      organizationId: ORGANIZATION, machineId: machineId("0"), eventId: "c0:1", serviceId: SERVICE, serviceName: "web", replica: "0", containerId: "c0", oom: false, occurredAt: new Date(),
    });
  }
  return { userId };
});

/** The claim URL's secret for `ORGANIZATION`, written where `claimOrganization` finds it. */
const claimable = Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const secret = yield* claimSecretFor(ORGANIZATION);
  yield* drizzle.update(organization).set({ claimSecretHash: hashClaimSecret(secret) }).where(eq(organization.id, ORGANIZATION));
  return secret;
});

const ada = Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const [person] = yield* drizzle.insert(user).values({ email: "ada@example.test", name: "Ada" }).returning();
  return person?.id ?? "";
});

const owners = Effect.fn(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ userId: member.userId }).from(member)
    .where(eq(member.organizationId, organizationId)).orderBy(member.userId);
  return rows.map((row) => row.userId);
});

const tearDown = (services: Services, organizationId = ORGANIZATION, attempt = 0) => {
  const runner: Parameters<typeof createTearDownAnonymousOrganization>[1] =
    makeInngestEffectRunner((program) => Effect.runPromise(program.pipe(Effect.provide(services))));
  const worker = createTearDownAnonymousOrganization(new Inngest({ id: "anonymous-teardown-test" }), runner);
  return Effect.promise(() => new InngestTestEngine({
    function: worker,
    events: [anonymousTeardownRequested.create({ organizationId })],
    steps: [{ id: "request-next-step", handler: () => ({ ids: ["event-1"] }) }],
    transformCtx: (ctx) => ({ ...mockCtx(ctx), attempt }),
  }).execute());
};

const sweep = (services: Services) => {
  const runner: Parameters<typeof createScheduleAnonymousSweep>[1] =
    makeInngestEffectRunner((program) => Effect.runPromise(program.pipe(Effect.provide(services))));
  const worker = createScheduleAnonymousSweep(new Inngest({ id: "anonymous-sweep-test" }), runner);
  return Effect.promise(() => new InngestTestEngine({
    function: worker, steps: [{ id: "request-teardowns", handler: () => ({ ids: ["event-1"] }) }],
  }).execute());
};

/** Rows naming `organizationId` in every table of every schema with an `organization_id` column. */
const rowsNaming = Effect.fn(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const tables = yield* drizzle.execute<{ schema: string; name: string }>(sql`
    select c.table_schema as schema, c.table_name as name
    from information_schema.columns c
    join information_schema.tables t on t.table_schema = c.table_schema and t.table_name = c.table_name
    where c.table_schema not in ('pg_catalog', 'information_schema') and c.column_name = 'organization_id' and t.table_type = 'BASE TABLE'
    order by c.table_schema, c.table_name`, "objects");
  expect(tables.length).toBeGreaterThan(20);
  expect(tables.map((table) => table.name)).toContain("analytics_site");
  const counts: Record<string, number> = {};
  for (const { schema, name } of tables) {
    const [row] = yield* drizzle.execute<{ count: number }>(sql`
      select count(*)::int as count from ${sql.identifier(schema)}.${sql.identifier(name)} where organization_id = ${organizationId}`, "objects");
    counts[`${schema}.${name}`] = row?.count ?? -1;
  }
  return counts;
});

const nothingLeft = Effect.fn(function* (organizationId: string) {
  const counts = yield* rowsNaming(organizationId);
  expect(Object.entries(counts).filter(([, count]) => count !== 0)).toEqual([]);
  const { drizzle } = yield* Database;
  expect(yield* drizzle.select({ id: user.id }).from(user).where(eq(user.email, `${organizationId}@anonymous.ployz.invalid`))).toEqual([]);
});

const organizationIds = Effect.gen(function* () {
  const { drizzle } = yield* Database;
  return yield* drizzle.select({ id: organization.id }).from(organization);
});

const pairingRows = Effect.gen(function* () {
  const { drizzle } = yield* Database;
  return yield* drizzle.select({ id: organizationPairing.organizationId, removalStartedAt: organizationPairing.removalStartedAt }).from(organizationPairing);
});

/** Moves every teardown timestamp `hours` into the past on the database clock, as if that long went by. */
const backdate = (hours: number) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  const by = sql.raw(`interval '${hours} hours'`);
  yield* drizzle.execute(sql`update organization_pairing set
    created_at = created_at - ${by}, removal_started_at = removal_started_at - ${by}, removal_answered_at = removal_answered_at - ${by}`);
  yield* drizzle.execute(sql`update config_removal_mark set at = at - ${hours * 3600} where organization_id = ${ORGANIZATION}`);
  yield* drizzle.execute(sql`update anonymous_teardown set waiting_since = waiting_since - ${by}, silent_since = silent_since - ${by}`);
});

const appClock = (shiftMs: number) => vi.spyOn(Date, "now").mockReturnValue(Date.now() + shiftMs);

/** Counts console lines that mention `text`, wherever Effect's logger writes them. */
const logLines = (text: string) => {
  const spies = (["log", "info", "warn", "error", "debug"] as const).map((method) => vi.spyOn(console, method));
  return {
    count: () => spies.flatMap((spy) => spy.mock.calls).filter((args) => inspect(args, { depth: null }).includes(text)).length,
    restore: () => spies.forEach((spy) => spy.mockRestore()),
  };
};

/** Holds `database`'s next transaction: `at: "start"` before its program runs, `at: "commit"` after it ran. */

it.live("removes only this Organization's agent: another sandbox's orphaned agent stays", () => Effect.gen(function* () {
  const services = yield* cloud("answering");
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 60_000));
    const other = yield* seedAnonymousStoreOrganization(OTHER, new Date(Date.now() + HOUR));
    const { drizzle } = yield* Database;
    yield* drizzle.delete(member).where(eq(member.userId, other.userId));
    const run = yield* tearDown(services);
    expect(run.result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "removed_organization" });
    yield* nothingLeft(ORGANIZATION);
    expect(yield* drizzle.select({ id: user.id }).from(user).where(eq(user.id, other.userId))).toEqual([{ id: other.userId }]);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("a claim decides liveness by the database clock, not the process's", () => Effect.gen(function* () {
  const services = yield* cloud("answering");
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 1_000));
    const secret = yield* claimable;
    const person = yield* ada;
    const clock = vi.spyOn(Date, "now").mockReturnValue(Date.now() - 2 * HOUR);
    const claimed = yield* Effect.result(claimAs(person, secret)).pipe(Effect.ensuring(Effect.sync(() => clock.mockRestore())));
    expect(Result.isFailure(claimed)).toBe(true);
    if (Result.isFailure(claimed)) expect(claimed.failure).toMatchObject({ _tag: "Conflict", message: "This sandbox expired." });
    expect(yield* owners(ORGANIZATION)).not.toContain(person);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("forgets a Server that stayed unreachable an hour after its pairing's revoke began, never on one failed probe", () => Effect.gen(function* () {
  const services = yield* cloud("unreachable");
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 2 * HOUR), { server: true });
    const { drizzle } = yield* Database;
    expect(yield* drizzle.select().from(organizationMachine)).not.toEqual([]);
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    const [pairing] = yield* pairingRows;
    expect(pairing?.id).toBe(ORGANIZATION);
    expect(pairing?.removalStartedAt).not.toBeNull();
    expect(yield* owners(ORGANIZATION)).toHaveLength(1);
    expect(yield* organizationIds).toEqual([{ id: ORGANIZATION }]);

    yield* backdate(2);
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "removed_organization" });
    expect(yield* pairingRows).toEqual([]);
    yield* nothingLeft(ORGANIZATION);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("never forgets a Server that answers, however long the token and the removal have lapsed", () => Effect.gen(function* () {
  const services = yield* cloud("answering");
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 48 * HOUR), { server: true });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    yield* backdate(2);
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    const [pairing] = yield* pairingRows;
    expect(pairing?.id).toBe(ORGANIZATION);
    expect(yield* organizationIds).toEqual([{ id: ORGANIZATION }]);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("leftover rows go with the Organization or not at all: a failed delete keeps the Organization for a retry", () => Effect.gen(function* () {
  const services = yield* cloud("answering");
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 60_000));
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`create function fail_cleanup() returns trigger language plpgsql as $$ begin raise exception 'cleanup unavailable'; end $$`);
    yield* drizzle.execute(sql`create trigger fail_cleanup before delete on analytics_site for each row execute function fail_cleanup()`);
    const failed = yield* tearDown(services);
    expect(failed.error).toBeDefined();
    expect(yield* organizationIds).toEqual([{ id: ORGANIZATION }]);
    expect(yield* drizzle.select({ id: analyticsSite.organizationId }).from(analyticsSite)).toEqual([{ id: ORGANIZATION }]);
    expect((yield* sweep(services)).result).toEqual({ organizationIds: [ORGANIZATION] });

    yield* drizzle.execute(sql`drop trigger fail_cleanup on analytics_site`);
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "removed_organization" });
    yield* nothingLeft(ORGANIZATION);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("the sweep names only Organizations an anonymous agent alone owns whose token lapsed", () => Effect.gen(function* () {
  const services = yield* cloud("answering");
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 60_000));
    yield* seedAnonymousStoreOrganization(OTHER, new Date(Date.now() + HOUR));
    yield* seedStoreOrganization(THIRD);
    yield* seedAnonymousStoreOrganization(FOURTH, new Date(Date.now() - HOUR));
    const { drizzle } = yield* Database;
    const [person] = yield* drizzle.select({ id: user.id }).from(user).where(eq(user.email, "ada@example.test"));
    yield* drizzle.insert(member).values({ userId: person?.id ?? "", organizationId: FOURTH, role: "owner" });
    const run = yield* sweep(services);
    expect(run.result).toEqual({ organizationIds: [ORGANIZATION] });
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("a Server that answers restarts the silence clock: silence after an answer waits another hour", () => Effect.gen(function* () {
  const servers = { answers: false };
  const services = yield* cloud(servers);
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 2 * HOUR), { server: true });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    yield* backdate(2);
    servers.answers = true;
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    servers.answers = false;
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    expect((yield* pairingRows).map((row) => row.id)).toEqual([ORGANIZATION]);
    expect(yield* organizationIds).toEqual([{ id: ORGANIZATION }]);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("one failed probe never forgets a Server that answered, however old the removal", () => Effect.gen(function* () {
  const servers = { answers: true };
  const services = yield* cloud(servers);
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 2 * HOUR), { server: true });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    yield* backdate(2);
    servers.answers = false;
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    expect((yield* pairingRows).map((row) => row.id)).toEqual([ORGANIZATION]);
    expect(yield* organizationIds).toEqual([{ id: ORGANIZATION }]);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("a process clock two hours ahead never forgets a Server that went silent seconds ago", () => Effect.gen(function* () {
  const services = yield* cloud("unreachable");
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 2 * HOUR), { server: true });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    const clock = appClock(2 * HOUR);
    const run = yield* tearDown(services).pipe(Effect.ensuring(Effect.sync(() => clock.mockRestore())));
    expect(run.result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    expect((yield* pairingRows).map((row) => row.id)).toEqual([ORGANIZATION]);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("the database clock decides every teardown time: liveness, lapse, the forget window and the day-long warning", () => Effect.gen(function* () {
  const servers = { answers: true };
  const services = yield* cloud(servers);
  const atAppClock = <A, E>(shiftMs: number, program: Effect.Effect<A, E>) => Effect.suspend(() => {
    const clock = appClock(shiftMs);
    return program.pipe(Effect.ensuring(Effect.sync(() => clock.mockRestore())));
  });
  yield* Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* seeded(new Date(Date.now() + HOUR), { server: true });
    expect((yield* atAppClock(48 * HOUR, tearDown(services))).result).toEqual({ organizationId: ORGANIZATION, state: "live", did: "nothing" });

    yield* drizzle.update(organizationToken).set({ expiresAt: sql`now() - interval '1 second'` });
    expect((yield* atAppClock(-48 * HOUR, sweep(services))).result).toEqual({ organizationIds: [ORGANIZATION] });
    const warned = logLines("waited a day");
    expect((yield* atAppClock(-48 * HOUR, tearDown(services))).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    expect((yield* atAppClock(48 * HOUR, tearDown(services))).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    const lines = warned.count();
    warned.restore();
    expect(lines).toBe(0);

    servers.answers = false;
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    yield* backdate(2);
    expect((yield* atAppClock(-2 * HOUR, tearDown(services))).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "removed_organization" });
    yield* nothingLeft(ORGANIZATION);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("warns once per Organization that waits a day on a Server that answers, however many runs follow", () => Effect.gen(function* () {
  const services = yield* cloud("answering");
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 2 * HOUR), { server: true });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    yield* backdate(25);
    const warned = logLines("waited a day");
    for (let run = 0; run < 3; run++) {
      expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    }
    const lines = warned.count();
    warned.restore();
    expect(lines).toBe(1);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("two runs at once both wait on a Server that answers and keep it", () => Effect.gen(function* () {
  const services = yield* cloud("answering");
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 2 * HOUR), { server: true });
    const runs = yield* Effect.promise(() => Promise.all([Effect.runPromise(tearDown(services)), Effect.runPromise(tearDown(services))]));
    expect(runs.map((run) => run.result)).toEqual([
      { organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" },
      { organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" },
    ]);
    expect((yield* pairingRows).map((row) => row.id)).toEqual([ORGANIZATION]);
    expect(yield* organizationIds).toEqual([{ id: ORGANIZATION }]);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("a Server that answers its pairing removal restarts the silence clock, even when it drops before confirming", () => Effect.gen(function* () {
  const server = { answersOnce: false, inspected: 0 };
  const services = yield* cloud({
    connect: async () => {
      if (!server.answersOnce) throw new Error("no route to the Server");
      server.answersOnce = false;
      return asTestDouble<Client>()({
        inspect: async () => { server.inspected++; return { management_clients: ["cloud"] }; },
        setPushTarget: async () => { throw new Error("the connection dropped"); },
        close: async () => undefined,
      });
    },
  });
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 2 * HOUR), { server: true });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    yield* backdate(2);
    server.answersOnce = true;
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    expect(server.inspected).toBe(1);
    expect((yield* pairingRows).map((row) => row.id)).toEqual([ORGANIZATION]);
    expect(yield* organizationIds).toEqual([{ id: ORGANIZATION }]);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("a Server that authenticates to its pairing removal restarts the silence clock, even when inspect then fails", () => Effect.gen(function* () {
  const server = { answersOnce: false, inspected: 0 };
  const services = yield* cloud({
    connect: async () => {
      if (!server.answersOnce) throw new Error("no route to the Server");
      server.answersOnce = false;
      return asTestDouble<Client>()({
        inspect: async () => { server.inspected++; throw new Error("the connection dropped"); },
        close: async () => undefined,
      });
    },
  });
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 2 * HOUR), { server: true });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    yield* backdate(2);
    server.answersOnce = true;
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    expect(server.inspected).toBe(1);
    expect((yield* pairingRows).map((row) => row.id)).toEqual([ORGANIZATION]);
    expect(yield* organizationIds).toEqual([{ id: ORGANIZATION }]);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("a Server's answer that Cloud fails to record fails the run, and its retry waits instead of forgetting the Server", () => Effect.gen(function* () {
  const server = { answersOnce: false };
  const services = yield* cloud({
    connect: async () => {
      if (!server.answersOnce) throw new Error("no route to the Server");
      server.answersOnce = false;
      return asTestDouble<Client>()({
        inspect: async () => ({ management_clients: ["cloud"] }),
        setPushTarget: async () => { throw new Error("the connection dropped"); },
        close: async () => undefined,
      });
    },
  });
  yield* Effect.gen(function* () {
    yield* seeded(new Date(Date.now() - 2 * HOUR), { server: true });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    yield* backdate(2);
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`create function fail_answer() returns trigger language plpgsql as $$ begin raise exception 'answer unrecorded'; end $$`);
    yield* drizzle.execute(sql`create trigger fail_answer before update of removal_answered_at on organization_pairing for each row execute function fail_answer()`);
    server.answersOnce = true;
    expect((yield* tearDown(services)).error).toBeDefined();
    yield* drizzle.execute(sql`drop trigger fail_answer on organization_pairing`);
    expect((yield* tearDown(services, ORGANIZATION, 1)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    expect((yield* pairingRows).map((row) => row.id)).toEqual([ORGANIZATION]);
    expect(yield* organizationIds).toEqual([{ id: ORGANIZATION }]);
  }).pipe(Effect.provide(services));
}), 60_000);

it.live("a new pairing starts its own silence clock: the old pairing's hour never forgets it", () => Effect.gen(function* () {
  const services = yield* cloud("unreachable");
  yield* Effect.gen(function* () {
    const { userId } = yield* seeded(new Date(Date.now() - 2 * HOUR), { server: true });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    yield* backdate(2);
    expect((yield* forgetServers({ userId, organizationId: ORGANIZATION })).ok).toBe(true);
    expect(yield* pairingRows).toEqual([]);
    yield* enrollStoreServer(ORGANIZATION, { secret: "ppair_replacement_generation", server: machineId("1") });
    const { drizzle } = yield* Database;
    yield* drizzle.update(organizationPairing).set({ founderMachineId: machineId("1") });
    expect((yield* tearDown(services)).result).toEqual({ organizationId: ORGANIZATION, state: "lapsed", did: "waited_on_servers" });
    expect((yield* pairingRows).map((row) => row.id)).toEqual([ORGANIZATION]);
    expect(yield* organizationIds).toEqual([{ id: ORGANIZATION }]);
  }).pipe(Effect.provide(services));
}), 60_000);
