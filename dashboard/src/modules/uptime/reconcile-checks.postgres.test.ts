import { randomUUID } from "node:crypto";
import { it } from "@effect/vitest";
import type { ContainerObservation, JsonValue, MachineRow, RuntimeView } from "@ployz/sdk";
import { sql, type SQL } from "drizzle-orm";
import { Effect } from "effect";
import { Inngest } from "inngest";
import { describe, expect, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import type { InstalledSpecs } from "#/modules/runtime/ployz.server";
import { OrganizationRuntime, type OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { sendUptimeAlerts } from "#/modules/uptime/alert-mail.server";
import { controlPlaneStatements } from "#/modules/uptime/incident-fence.test-fixture";
import { reconcileUptimeChecks } from "#/modules/uptime/reconcile-checks.server";
import { Database } from "#/server/database.server";
import { machineId } from "#/test/ids";
import { enrollStoreServer, seedStoreOrganization, type StoreCloud, storeTestCloud } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000f401";
const NAMESPACE = "shop--production";
const SERVER = machineId("1");
const HOST = "web.acme.test";

interface Servers {
  session: "connected" | "unreachable" | "no_connection";
  machines: { id: string; membership: string }[];
  incomplete: { kind: string; key: string }[];
  /** The hostnames running containers publish, by the replicated rows. */
  rows: string[];
  /** The hostnames each Server's own containers publish, and whether every Server listed them. */
  installed: string[];
  complete: boolean;
}

const healthy = (hostnames: string[]): Servers => ({
  session: "connected", machines: [{ id: SERVER, membership: "up" }], incomplete: [], rows: hostnames, installed: hostnames, complete: true,
});

const publishing = (hostname: string) => ({ ports: [{ mode: "ingress", hostname, load_balancer_port: 443, container_port: 80, http_protocol: "http1" }] });

const runtimeOf = (servers: Servers) => asTestDouble<OrganizationRuntimeService>()({
  open: () => Effect.succeed(servers.session !== "connected" ? { status: servers.session } : {
    status: "connected",
    connected: {
      runtimeRows: () => Effect.succeed(asTestDouble<RuntimeView>()({
        machines: servers.machines.map(({ id, membership }) => asTestDouble<MachineRow>()({ machine: { id }, membership })),
        containers: servers.rows.map((hostname) =>
          asTestDouble<ContainerObservation>()({ namespace: NAMESPACE, runtime: { state: "running" }, resolved_spec: publishing(hostname) })),
        incomplete: servers.incomplete,
      })),
      installedSpecs: () => Effect.succeed(asTestDouble<InstalledSpecs>()({ specs: servers.installed.map(publishing), complete: servers.complete })),
    },
  }),
});

type CheckRow = { enabled: boolean; retired: boolean; revision: number };

/** Organization Acme with one Server and a check on `web` at HOST. `servers` is what its Cluster answers; tests change it. */
const setup = Effect.fn(function* () {
  const inngest = new Inngest({ id: "reconcile-checks-test" });
  const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
  const services = yield* storeTestCloud({ inngest, env: { APP_URL: "https://cloud.example.com" } });
  const servers = healthy([HOST]);
  const provide = <A, E>(effect: Effect.Effect<A, E, StoreCloud>) =>
    effect.pipe(Effect.provideService(OrganizationRuntime, runtimeOf(servers)), Effect.provide(services));
  yield* provide(seedStoreOrganization(ORGANIZATION, { name: "Acme", slug: "acme" }));
  yield* provide(enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_uptime", server: SERVER }));
  const query = <Row extends Record<string, JsonValue>>(statement: SQL) => provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    return yield* drizzle.execute<Row>(statement, "objects");
  }).pipe(Effect.orDie));
  const [check] = yield* query<{ id: string }>(sql`
    insert into uptime_check (organization_id, name, url, namespace, service_id)
    values (${ORGANIZATION}, 'web', ${`https://${HOST}/health`}, ${NAMESPACE}, 'config-store-id') returning id`);
  if (check === undefined) throw new Error("no check");
  const statement = (text: string, values: readonly JsonValue[]) => query<{ applied: number }>(
    sql.join(text.split(/\$(\d+)/).map((part, index) => (index % 2 === 0 ? sql.raw(part) : sql`${values[Number(part) - 1]}`))));
  /** Open an incident as the checker does, having judged the check at `revision`; how many it opened. */
  const open = (openedAt: string, revision = 1) => Effect.map(statement(controlPlaneStatements.open, [check.id, revision, randomUUID(), openedAt,
    { quorum: { distinctRegions: 2 }, observations: [] }, { transition: "opened" }]), (rows) => rows[0]?.applied);
  const row = () => Effect.map(query<CheckRow>(sql`
    select enabled, retired_at is not null as retired, revision from uptime_check where id = ${check.id}`), (rows) => rows[0]);
  const incidents = () => query<{ closed: boolean; kind: string | null }>(sql`
    select closed_at is not null as closed, closed_by->>'kind' as kind from uptime_incident where check_id = ${check.id} order by opened_at`);
  const alerts = () => query<{ kind: string; state: string }>(sql`
    select a.kind, a.state from uptime_alert a join uptime_incident i on i.id = a.incident_id where i.check_id = ${check.id} order by i.opened_at, a.kind`);
  const notices = () => query<{ resolved: boolean }>(sql`
    select resolved_at is not null as resolved from notification where organization_id = ${ORGANIZATION} and kind = 'uptime'`);
  return {
    servers, query, open, row, incidents, alerts, notices, mails: () => send.mock.calls.length,
    reconcile: (now: string) => provide(reconcileUptimeChecks(ORGANIZATION, new Date(now))),
    mail: (now: string) => provide(sendUptimeAlerts(new Date(now))),
  };
});

describe("reconcileUptimeChecks", () => {
  it.live("a removed Service's check stops, its outage closes and its notice resolves, with no mail that it is back", () => Effect.gen(function* () {
    const { servers, open, row, incidents, alerts, notices, mails, reconcile, mail } = yield* setup();
    yield* open("2026-10-14T03:02:00Z");
    yield* mail("2026-10-14T03:03:00Z");
    expect(yield* notices()).toEqual([{ resolved: false }]);
    expect(mails()).toBe(1);
    Object.assign(servers, healthy([]));

    // Two workers at once, then a repeat.
    const runs = yield* Effect.all([reconcile("2026-10-14T03:05:00Z"), reconcile("2026-10-14T03:05:00Z")], { concurrency: "unbounded" });
    expect(runs.reduce((total, run) => total + run.retired, 0)).toBe(1);
    expect(yield* reconcile("2026-10-14T03:10:00Z")).toEqual({ retired: 0, revived: 0 });
    yield* mail("2026-10-14T03:11:00Z");

    expect(yield* row()).toEqual({ enabled: false, retired: true, revision: 2 });
    expect(yield* open("2026-10-14T03:12:00Z")).toBe(0);
    expect(yield* incidents()).toEqual([{ closed: true, kind: "check_retired" }]);
    expect(yield* alerts()).toEqual([{ kind: "opened", state: "sent" }]);
    expect(yield* notices()).toEqual([{ resolved: true }]);
    expect(mails()).toBe(1);
  }));

  it.live("an outage that starts as its Service is removed is never mailed", () => Effect.gen(function* () {
    const { servers, open, row, alerts, notices, mails, mail } = yield* setup();
    Object.assign(servers, healthy([]));
    yield* open("2026-10-14T03:02:00Z");

    yield* mail("2026-10-14T03:03:00Z");

    expect(yield* row()).toMatchObject({ enabled: false, retired: true });
    expect(yield* alerts()).toEqual([{ kind: "opened", state: "expired" }]);
    expect(yield* notices()).toEqual([]);
    expect(mails()).toBe(0);
  }));

  it.live("Servers that didn't all answer retire nothing, and the outage is mailed", () => Effect.gen(function* () {
    const { servers, open, row, mails, reconcile, mail } = yield* setup();
    const other = machineId("2");
    const partial = {
      "no Cluster paired": { session: "no_connection" },
      "Cluster out of reach": { session: "unreachable" },
      "no Servers listed yet": { machines: [] },
      "a Server off": { machines: [{ id: SERVER, membership: "up" }, { id: other, membership: "down" }] },
      "a Server Cloud holds not listed": { machines: [{ id: other, membership: "up" }] },
      "a Server's row unread": { incomplete: [{ kind: "machine", key: other }] },
      "a Server that didn't list its containers": { complete: false },
      "rows behind the Servers": { installed: [HOST] },
    } satisfies Record<string, Partial<Servers>>;
    for (const [name, answer] of Object.entries(partial)) {
      Object.assign(servers, healthy([]), answer);
      expect(yield* reconcile("2026-10-14T03:05:00Z"), name).toEqual({ retired: 0, revived: 0 });
    }
    expect(yield* row()).toEqual({ enabled: true, retired: false, revision: 1 });

    yield* open("2026-10-14T03:06:00Z");
    yield* mail("2026-10-14T03:07:00Z");
    expect(mails()).toBe(1);
  }));

  it.live("a Service that comes back is checked again with its history, and one a person turned off stays off", () => Effect.gen(function* () {
    const { servers, query, open, row, incidents, reconcile } = yield* setup();
    yield* open("2026-10-14T03:02:00Z");
    Object.assign(servers, healthy(["other.acme.test"]));
    yield* reconcile("2026-10-14T03:05:00Z");
    Object.assign(servers, healthy([HOST]));

    expect(yield* reconcile("2026-10-14T04:00:00Z")).toEqual({ retired: 0, revived: 1 });
    expect(yield* reconcile("2026-10-14T04:05:00Z")).toEqual({ retired: 0, revived: 0 });

    expect(yield* row()).toEqual({ enabled: true, retired: false, revision: 3 });
    expect(yield* incidents()).toEqual([{ closed: true, kind: "check_retired" }]);
    expect(yield* open("2026-10-14T04:06:00Z", 3)).toBe(1);

    yield* query(sql`update uptime_check set enabled = false`);
    for (const hostnames of [[], [HOST]]) {
      Object.assign(servers, healthy(hostnames));
      expect(yield* reconcile("2026-10-14T05:00:00Z")).toEqual({ retired: 0, revived: 0 });
    }
    expect(yield* row()).toEqual({ enabled: false, retired: false, revision: 3 });
  }));
});
