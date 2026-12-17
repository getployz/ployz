import { randomUUID } from "node:crypto";
import { it } from "@effect/vitest";
import { InngestTestEngine } from "@inngest/test";
import type { JsonValue, SavedServiceIntent } from "@ployz/sdk";
import { sql, type SQL } from "drizzle-orm";
import { Deferred, Effect, Fiber } from "effect";
import { TestClock } from "effect/testing";
import { Inngest } from "inngest";
import { expect, vi } from "vitest";
import { createRunStoreDeployment } from "#/modules/config-store/store-deployment.inngest";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { configDeploymentAdmitted } from "#/modules/config-store/config-store.events";
import { uptimeBackfillRequested } from "#/modules/uptime/uptime.events";
import { controlPlaneStatements } from "#/modules/uptime/incident-fence.test-fixture";
import { createUptimeMaintenanceFunctions } from "#/modules/uptime/maintenance.inngest";
import { syncUptimeChecks } from "#/modules/uptime/uptime-sync.server";
import { makeInngestEffectRunner } from "#/modules/inngest/run.server";
import { asTestDouble } from "#/lib/test-double";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { withRows } from "#/test/organization-runtime";
import { seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000b001";
const PROJECT = "00000000-0000-4000-8000-00000000b002";
const ENVIRONMENT = "00000000-0000-4000-8000-00000000b003";
const SERVICE = "00000000-0000-4000-8000-00000000b004";
const DEPLOYED = "00000000-0000-4000-8000-00000000b101";
const CLUSTER_DOMAIN = "acme.ployz.test";
const here = { project: null, environment: null };

type Healthcheck = { type: "none" } | { type: "http"; path: string; timeoutSeconds: number };
type CheckRow = {
  id: string; name: string; url: string; source: string; interval_seconds: number; timeout_ms: number; expect: string;
  enabled: boolean; revision: number; environment_id: string; service_id: string; updated_at: string; probe_requested_at: string | null;
  login_pass: string | null;
};

/**
 * Cloud with the Store open on a fresh database: Service `web` in Environment ENVIRONMENT, and Deployment DEPLOYED
 * admitted with the Cluster Domain frozen. `apply` writes the Service's Applied State row as the Store's `advance` does.
 */
const setup = Effect.fn(function* () {
  const services = yield* storeTestCloud();
  yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
  const store = yield* cloudStore.pipe(Effect.provide(services));
  const write = (command: Parameters<typeof store.write>[1]) => Effect.promise(() => store.write(ORGANIZATION, command));
  yield* write({ command: "create_project", id: PROJECT, name: "shop", default_environment: ENVIRONMENT });
  yield* write({ command: "create_service", id: SERVICE, environment: here, name: "web", image: "nginx:1" });
  yield* write({ command: "admit", admit: "deploy", id: DEPLOYED, environment: here, services: [], version: null, accept_volume_loss: [] });

  const query = <Row extends Record<string, JsonValue>>(statement: SQL) => Effect.gen(function* () {
    const { drizzle } = yield* Database;
    return yield* drizzle.execute<Row>(statement, "objects");
  }).pipe(Effect.orDie, Effect.provide(services));
  yield* query(sql`update config_deployment set cluster_domain = ${CLUSTER_DOMAIN} where id = ${DEPLOYED}`);
  const [introduced] = yield* query<{ node: string }>(
    sql`select node from config_node_introduction where environment_id = ${ENVIRONMENT} and node_id = ${SERVICE}`);
  if (introduced === undefined) throw new Error("the Store introduced no Service");
  const saved = JSON.parse(introduced.node) as SavedServiceIntent;

  const apply = (config: { prefixes: string[]; healthcheck: Healthcheck; customDomains?: string[]; login?: boolean }) => {
    const node = JSON.stringify({
      ...saved,
      config: {
        ...saved.config,
        healthcheck: config.healthcheck,
        managedHostnames: config.prefixes.map((prefix) => ({ prefix, targetPort: null, login: config.login ? {} : undefined })),
        routes: (config.customDomains ?? []).map((hostname) => ({ id: hostname, hostname, targetPort: null })),
      },
    });
    return query(sql`
      insert into config_applied (environment_id, node_id, organization_id, deployment_id, node_type, node)
      values (${ENVIRONMENT}, ${SERVICE}, ${ORGANIZATION}, ${DEPLOYED}, 'service', ${node})
      on conflict (environment_id, node_id) do update set deployment_id = excluded.deployment_id, node = excluded.node`);
  };
  const sync = syncUptimeChecks(ORGANIZATION, ENVIRONMENT).pipe(Effect.provide(services));
  const syncReading = (...answers: Array<Record<string, string> | "unreachable">) => Effect.gen(function* () {
    const syncing = yield* Effect.forkChild(readingSync(answers));
    while (syncing.pollUnsafe() === undefined) yield* TestClock.adjust("1 second");
    return yield* Fiber.join(syncing);
  }).pipe(Effect.provide(TestClock.layer()));
  const readingSync = (answers: Array<Record<string, string> | "unreachable">) => syncUptimeChecks(ORGANIZATION, ENVIRONMENT).pipe(
    Effect.provideService(OrganizationRuntime, withRows({
      cancel: () => Effect.void,
      attach: () => Effect.void,
      open: () => Effect.sync(() => (answers.length > 1 ? answers.shift() : answers[0]) ?? "unreachable").pipe(Effect.map((passes) => passes === "unreachable"
        ? { status: "unreachable" as const, error: null }
        : { status: "connected" as const, connected: asTestDouble<PloyzSession>()({ readUptimePasses: () => Effect.succeed(passes) }) })),
    })),
    Effect.provide(services),
  );
  const syncProbing = (deployment: string) => syncUptimeChecks(ORGANIZATION, ENVIRONMENT, deployment).pipe(Effect.provide(services));
  const checks = query<CheckRow>(sql`select *, updated_at::text, probe_requested_at::text from uptime_check order by created_at`);
  const runner: Parameters<typeof createRunStoreDeployment>[1] =
    makeInngestEffectRunner((program) => Effect.runPromise(program.pipe(Effect.provide(services))));
  const worker = createRunStoreDeployment(new Inngest({ id: "uptime-sync-test" }), runner);
  /** One delivery of DEPLOYED's admission; `applied` stands in for a runner that applied it. */
  const deliver = (applied: boolean) => Effect.promise(() => new InngestTestEngine({
    function: worker,
    events: [{ name: configDeploymentAdmitted.name, data: { organizationId: ORGANIZATION, environmentId: ENVIRONMENT, deploymentId: DEPLOYED } }],
    // The test engine gives each step its own runId where Inngest keeps one per run, so a real begin would outrank
    // the runner that claims next.
    steps: [
      { id: "begin", handler: () => true },
      ...applied
        ? [
          { id: "run-deployment", handler: () => ({ ran: { id: DEPLOYED, status: "applied", remove: false } }) },
          { id: "delete-orphan-mirrors", handler: () => null },
        ]
        : [],
    ],
  }).execute());
  const backfill = createUptimeMaintenanceFunctions(new Inngest({ id: "uptime-backfill-test" }), (program) =>
    Effect.runPromise(program.pipe(Effect.provide(services)))).find(({ opts }) => opts.id === "uptime-backfill");
  if (backfill === undefined) throw new Error("no uptime-backfill function");
  /** One run of the backfill, as an operator sends it once after rollout. */
  const runBackfill = Effect.promise(() => new InngestTestEngine({
    function: backfill,
    events: [{ name: uptimeBackfillRequested.name, data: {} }],
  }).execute());
  /** `program` inside one open transaction, as a sync that has not committed yet. */
  const inTransaction = <A, E>(program: Effect.Effect<A, E, Database>) =>
    Effect.gen(function* () { return yield* (yield* Database).transaction(program); }).pipe(Effect.provide(services));
  /** The control plane's own open at revision 1, with its literals in place of the Rust checker's parameters. */
  const openIncident = Effect.fn(function* (checkId: string) {
    const evidence = `'${JSON.stringify({ observations: [] })}'`;
    const opened = randomUUID();
    const literals = [`'${checkId}'`, "1", `'${opened}'`, "now()", evidence, evidence];
    yield* query(sql.raw(controlPlaneStatements.open.replace(/\$(\d)/g, (_, n: string) => literals[Number(n) - 1] ?? "")));
    return opened;
  });
  return { query, apply, sync, syncReading, syncProbing, checks, deliver, runBackfill, inTransaction, openIncident };
});

const none: Healthcheck = { type: "none" };
const http = (path: string): Healthcheck => ({ type: "http", path, timeoutSeconds: 5 });

it.live("an applied Deployment creates one check per generated domain, with the table's defaults", () => Effect.gen(function* () {
  const { apply, checks, deliver } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: http("/healthz") });
  yield* deliver(true);
  expect(yield* checks).toEqual([expect.objectContaining({
    name: "web", url: `https://web-shop.${CLUSTER_DOMAIN}/healthz`, source: "service", environment_id: ENVIRONMENT, service_id: SERVICE,
    interval_seconds: 300, timeout_ms: 10000, expect: "below_400", enabled: true, revision: 1,
  })]);
}));

it.live("a Service without an HTTP healthcheck is checked at /, and one without a generated domain is not checked", () => Effect.gen(function* () {
  const { apply, sync, checks } = yield* setup();
  yield* apply({ prefixes: [], healthcheck: http("/healthz") });
  yield* sync;
  expect(yield* checks).toEqual([]);
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* sync;
  expect((yield* checks).map((check) => check.url)).toEqual([`https://web-shop.${CLUSTER_DOMAIN}/`]);
}));

it.live("a Service with only custom domains is checked at its first, and a generated domain wins over them", () => Effect.gen(function* () {
  const { apply, sync, checks } = yield* setup();
  yield* apply({ prefixes: [], customDomains: ["acme.com", "www.acme.com"], healthcheck: http("/healthz") });
  yield* sync;
  expect((yield* checks).map((check) => check.url)).toEqual(["https://acme.com/healthz"]);
  yield* apply({ prefixes: ["web-shop"], customDomains: ["acme.com"], healthcheck: http("/healthz") });
  yield* sync;
  expect((yield* checks).map((check) => check.url)).toEqual([`https://web-shop.${CLUSTER_DOMAIN}/healthz`]);
}));

it.live("an unchanged URL writes nothing", () => Effect.gen(function* () {
  const { apply, sync, checks } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* sync;
  const before = yield* checks;
  yield* sync;
  expect(yield* checks).toEqual(before);
  expect(before).toEqual([expect.objectContaining({ revision: 1 })]);
}));

it.live("a URL change bumps the revision and closes the open incident as check_changed with no alert", () => Effect.gen(function* () {
  const { apply, sync, checks, query, openIncident } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* sync;
  const [created] = yield* checks;
  if (created === undefined) throw new Error("no check");
  const opened = yield* openIncident(created.id);

  yield* apply({ prefixes: ["web-shop"], healthcheck: http("/up") });
  yield* sync;
  expect(yield* checks).toEqual([expect.objectContaining({
    id: created.id, url: `https://web-shop.${CLUSTER_DOMAIN}/up`, expect: "below_400", revision: 2,
  })]);
  expect(yield* query(sql`select id, closed_by from uptime_incident`)).toEqual([{ id: opened, closed_by: { kind: "check_changed" } }]);
  expect(yield* query(sql`select incident_id, kind from uptime_alert`)).toEqual([{ incident_id: opened, kind: "opened" }]);

  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* sync;
  expect(yield* checks).toEqual([expect.objectContaining({ url: `https://web-shop.${CLUSTER_DOMAIN}/`, expect: "below_500", revision: 3 })]);
}));

// Checks created before below_500 existed hold the old default at /; this is how they converge.
it.live("a pass-rule change alone bumps the revision and closes the open incident as check_changed", () => Effect.gen(function* () {
  const { apply, sync, checks, query, openIncident } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* sync;
  const [created] = yield* checks;
  if (created === undefined) throw new Error("no check");
  yield* query(sql`update uptime_check set expect = 'below_400' where id = ${created.id}`);
  const opened = yield* openIncident(created.id);

  yield* sync;
  expect(yield* checks).toEqual([expect.objectContaining({
    id: created.id, url: `https://web-shop.${CLUSTER_DOMAIN}/`, expect: "below_500", revision: 2,
  })]);
  expect(yield* query(sql`select id, closed_by from uptime_incident`)).toEqual([{ id: opened, closed_by: { kind: "check_changed" } }]);
  expect(yield* query(sql`select incident_id, kind from uptime_alert`)).toEqual([{ incident_id: opened, kind: "opened" }]);
}));

it.live("a removed generated domain deletes the check", () => Effect.gen(function* () {
  const { apply, sync, checks } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* sync;
  yield* apply({ prefixes: [], healthcheck: none });
  yield* sync;
  expect(yield* checks).toEqual([]);
}));

it.live("a Service leaving Applied State deletes its check, with no sync", () => Effect.gen(function* () {
  const { apply, sync, checks, query } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* sync;
  // The statement the Store's advance runs for a removed node.
  yield* query(sql`delete from config_applied where environment_id = ${ENVIRONMENT} and node_id = ${SERVICE}`);
  expect(yield* checks).toEqual([]);
}));

it.live("a deleted Environment deletes its checks, with no sync", () => Effect.gen(function* () {
  const { apply, sync, checks, query } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* sync;
  // The statement the Store's teardown runs.
  yield* query(sql`delete from config_environment where id = ${ENVIRONMENT}`);
  expect(yield* checks).toEqual([]);
}));

// A failed Deployment can still advance Applied State for the nodes it reached before failing.
it.live("a failed Deployment still moves the check to what applied", () => Effect.gen(function* () {
  const { apply, sync, checks, deliver } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* sync;
  yield* apply({ prefixes: ["web-shop"], healthcheck: http("/up") });
  // No Server is enrolled, so the real runner fails the Deployment.
  const run = yield* deliver(false);
  expect(run.result).toMatchObject({ ran: { id: DEPLOYED, status: "failed" } });
  expect(yield* checks).toEqual([expect.objectContaining({ url: `https://web-shop.${CLUSTER_DOMAIN}/up`, revision: 2 })]);
}));

// The function's concurrency key runs one delivery per Environment at a time, so a retry follows the first.
it.live("a retried delivery converges on one check", () => Effect.gen(function* () {
  const { apply, checks, deliver } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: http("/up") });
  yield* deliver(true);
  // Each delivery asks for a probe again, which only moves the request.
  const withoutProbe = Effect.map(checks, (rows) => rows.map(({ probe_requested_at: _, ...row }) => row));
  const first = yield* withoutProbe;
  yield* deliver(true);
  yield* deliver(true);
  expect(first).toHaveLength(1);
  expect(yield* withoutProbe).toEqual(first);
}));

// A Service applied before the uptime rollout has no Deployment to trigger its sync.
it.live("the backfill gives a Service applied before rollout its check, and a second run changes nothing", () => Effect.gen(function* () {
  const { apply, checks, runBackfill } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: http("/healthz") });
  expect(yield* checks).toEqual([]);
  yield* runBackfill;
  const first = yield* checks;
  expect(first).toEqual([expect.objectContaining({ url: `https://web-shop.${CLUSTER_DOMAIN}/healthz`, revision: 1 })]);
  yield* runBackfill;
  expect(yield* checks).toEqual(first);
}));

// The backfill holds no Deployment's slot, so a Deployment's sync can run beside it.
it.live("a sync waits for an uncommitted sync of the same Environment, then reads what applied since", () => Effect.gen(function* () {
  const { query, apply, sync, checks, inTransaction } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  const synced = yield* Deferred.make<void>();
  const release = yield* Deferred.make<void>();
  const first = yield* Effect.forkChild(inTransaction(syncUptimeChecks(ORGANIZATION, ENVIRONMENT).pipe(
    Effect.andThen(Deferred.succeed(synced, undefined)),
    Effect.andThen(Deferred.await(release)),
  )));
  yield* Deferred.await(synced);
  yield* apply({ prefixes: ["web-shop"], healthcheck: http("/up") });
  const second = yield* Effect.forkChild(sync);
  yield* Effect.promise(() => vi.waitFor(async () => {
    expect(await Effect.runPromise(query(sql`select 1 from pg_stat_activity where datname = current_database() and wait_event_type = 'Lock'`)))
      .not.toHaveLength(0);
  }, { timeout: 10_000 }));
  expect(second.pollUnsafe()).toBeUndefined();
  yield* Deferred.succeed(release, undefined);
  yield* Fiber.join(first);
  yield* Fiber.join(second);
  expect(yield* checks).toEqual([expect.objectContaining({ url: `https://web-shop.${CLUSTER_DOMAIN}/up`, revision: 2 })]);
}));

it.live("an applied Deployment asks for a probe of its Services' checks, and a failed one does not", () => Effect.gen(function* () {
  const { apply, sync, checks, deliver } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* sync;
  yield* deliver(false);
  expect(yield* checks).toEqual([expect.objectContaining({ probe_requested_at: null })]);
  yield* deliver(true);
  expect(yield* checks).toEqual([expect.objectContaining({ probe_requested_at: expect.any(String) })]);
}));

it.live("a sync probes only the checks of Services the given Deployment applied", () => Effect.gen(function* () {
  const { apply, syncProbing, checks } = yield* setup();
  yield* apply({ prefixes: ["web-shop"], healthcheck: none });
  yield* syncProbing(randomUUID());
  expect(yield* checks).toEqual([expect.objectContaining({ probe_requested_at: null })]);
  yield* syncProbing(DEPLOYED);
  expect(yield* checks).toEqual([expect.objectContaining({ probe_requested_at: expect.any(String) })]);
}));

it.live("a login domain's check carries the pass its Servers give, keeps it while they don't answer, and drops it once public", () => Effect.gen(function* () {
  const { apply, checks, syncReading } = yield* setup();
  const host = `web-shop.${CLUSTER_DOMAIN}`;
  yield* apply({ prefixes: ["web-shop"], healthcheck: http("/healthz"), login: true });
  yield* syncReading("unreachable", { [host]: "first" });
  expect(yield* checks).toEqual([expect.objectContaining({ url: `https://${host}/healthz`, login_pass: "first", revision: 1 })]);
  yield* syncReading("unreachable");
  expect(yield* checks).toEqual([expect.objectContaining({ login_pass: "first", revision: 1 })]);
  yield* syncReading({ [host]: "second" });
  expect(yield* checks).toEqual([expect.objectContaining({ login_pass: "second", revision: 2 })]);
  yield* apply({ prefixes: ["web-shop"], healthcheck: none, login: true });
  yield* syncReading({ [host]: "second" });
  expect(yield* checks).toEqual([expect.objectContaining({ url: `https://${host}/`, login_pass: null })]);
  yield* apply({ prefixes: ["web-shop"], healthcheck: http("/healthz") });
  yield* syncReading({ [host]: "second" });
  expect(yield* checks).toEqual([expect.objectContaining({ url: `https://${host}/healthz`, login_pass: null })]);
}));
