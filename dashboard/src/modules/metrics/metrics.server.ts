import "@tanstack/react-start/server-only";
import { Clock, Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { readStore as readConfigStore } from "#/modules/config-store/config-store.server";
import { environmentServices, findService } from "#/modules/config-store/store-lookup.server";
import { observeConfigured } from "#/modules/observe-store/clickhouse.server";
import { requireAccess } from "#/modules/organization/access.server";
import { AppConfig } from "#/server/config.server";
import { resolveRange } from "#/lib/time-range";
import { hostHistory, markerOf, serviceHistory, servicePoints, type CrashEvent, type DiskRow, type MetricRow } from "./metrics-history";
import { silentSince, stepFor } from "./metrics-series";
import { readCrashEvents, readEachServiceCrashEvents, readHostReadings, readMachineServiceRows, readOrganizationHostMeterReadings, readServiceReadings, type StoreRange } from "./metrics-store.server";
import { serverServiceUsageKey, type EnvironmentCrashes, type HostHistory, type MetricRead, type MetricWindow, type OrganizationServerMetersRead, type ReadEnvironmentCrashesInput, type ReadOrganizationServerMetersInput, type ReadRuntimeServiceMetricsInput, type ReadServerMetricsInput, type ReadServerServiceUsageInput, type ReadServiceMetricsInput, type ServerServiceUsageRead, type ServiceHistory, type ServicePoint } from "./metrics";

/** Runs `reading` against this Cloud's ClickHouse, or answers that metrics aren't enabled. */
const readStore = Effect.fn("Metrics.readStore")(function* <History, E, R>(
  window: MetricWindow, at: number, reading: (range: StoreRange) => Effect.Effect<MetricRead<History>, E, R>,
) {
  if (!(yield* observeConfigured)) return { type: "not_configured", window, at } satisfies MetricRead<History>;
  return yield* reading({ window, stepMs: stepFor(window) });
});

/** The Service's rows and crash events as one read. Every Machine's rows sit in its own entry. */
const readService = Effect.fn("Metrics.readService")(function* (organizationId: string, namespace: string, service: string, window: MetricWindow, at: number) {
  const asRead = (range: StoreRange, rows: readonly MetricRow[], crashes: readonly CrashEvent[], latest: number | null): MetricRead<ServiceHistory> => {
    const silent = latest === null ? undefined : silentSince(latest, window, at);
    return {
      type: "history", window, at, history: serviceHistory(rows, crashes, { ...range, at }),
      ...(silent !== undefined && { silentSince: silent }),
    };
  };
  // The verify dashboard has no ClickHouse; production builds drop this branch and the fixture with it.
  if (import.meta.env.DEV && (yield* AppConfig).verify.metrics) {
    const { verifyServiceData } = yield* Effect.promise(() => import("./metrics.verify-fixture"));
    const range = { window, stepMs: stepFor(window) };
    const { rows, crashes } = verifyServiceData(service, range);
    return asRead(range, rows, crashes, rows.length > 0 ? at : null);
  }
  return yield* readStore(window, at, (range) => Effect.gen(function* () {
    const [crashes, { rows, latest }] = yield* Effect.all([
      readCrashEvents(organizationId, range, { namespace, service }),
      readServiceReadings(organizationId, range, namespace, service),
    ], { concurrency: "unbounded" });
    return asRead(range, rows, crashes, latest);
  }));
});

/** A Service's metrics summed over every Server it runs on, with each Server's own. */
export const readServiceMetrics = Effect.fn("Metrics.readServiceMetrics")(function* (actor: Actor, input: ReadServiceMetricsInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "metrics:read");
  const at = yield* Clock.currentTimeMillis;
  const window = resolveRange(input, at);
  const found = yield* findService(organization.id, input.environmentId, input.service);
  // An undeployed Service has nothing on any Server yet. Its own name is no stand-in, since after a rename it can be another Service's runtime name.
  if (found === null) return { type: "history", window, at, history: { stepMs: stepFor(window), points: [], servers: [] } } satisfies MetricRead<ServiceHistory>;
  return yield* readService(organization.id, found.namespace, found.runtime, window, at);
});

export const readEnvironmentCrashes = Effect.fn("Metrics.readEnvironmentCrashes")(function* (actor: Actor, input: ReadEnvironmentCrashesInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "metrics:read");
  const at = yield* Clock.currentTimeMillis;
  const window = resolveRange(input, at);
  const known = yield* environmentServices(organization.id, input.environmentId);
  if (known === null) return { type: "history", window, at, history: {} } satisfies MetricRead<EnvironmentCrashes>;
  const { services } = yield* readConfigStore(organization.id, { query: "services", environment: { project: known.project, environment: known.environment } });
  const runtimes = services.flatMap((service) => {
    const runtime = known.services[service.name];
    return runtime === undefined ? [] : [[service.id, runtime] as const];
  });
  const byId = (crashes: readonly CrashEvent[]): MetricRead<EnvironmentCrashes> => ({
    type: "history", window, at,
    history: Object.fromEntries(runtimes.map(([id, runtime]) => [id, crashes.filter((event) => event.service === runtime).map(markerOf)])),
  });
  if (import.meta.env.DEV && (yield* AppConfig).verify.metrics) {
    const { verifyServiceData } = yield* Effect.promise(() => import("./metrics.verify-fixture"));
    const range = { window, stepMs: stepFor(window) };
    return byId(runtimes.flatMap(([, runtime]) => verifyServiceData(runtime, range).crashes));
  }
  return yield* readStore(window, at, (range) => readEachServiceCrashEvents(organization.id, range, known.namespace, runtimes.map(([, runtime]) => runtime)).pipe(
    Effect.map(byId),
  ));
});

export const readRuntimeServiceMetrics = Effect.fn("Metrics.readRuntimeService")(function* (actor: Actor, input: ReadRuntimeServiceMetricsInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "metrics:read");
  const at = yield* Clock.currentTimeMillis;
  return yield* readService(organization.id, input.namespace, input.name, resolveRange(input, at), at);
});

export const readServerMetrics = Effect.fn("Metrics.readServer")(function* (actor: Actor, input: ReadServerMetricsInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "metrics:read");
  const at = yield* Clock.currentTimeMillis;
  const window = resolveRange(input, at);
  // A Server with rows in view has a history, gaps included, which says when it went silent. One with none is not
  // reporting only if it is silent now too.
  const asRead = (range: StoreRange, rows: readonly MetricRow[], disk: readonly DiskRow[], latest: number | null): MetricRead<HostHistory> => {
    const silent = latest === null ? undefined : silentSince(latest, window, at);
    if (rows.length === 0 && disk.length === 0 && (latest === null || silent !== undefined)) return { type: "not_reporting", window, at };
    return { type: "history", window, at, history: hostHistory(rows, disk, { ...range, at }), ...(silent !== undefined && { silentSince: silent }) };
  };
  if (import.meta.env.DEV && (yield* AppConfig).verify.metrics) {
    const { verifyServerData } = yield* Effect.promise(() => import("./metrics.verify-fixture"));
    const range = { window, stepMs: stepFor(window) };
    const { rows, disk, reporting } = verifyServerData(input.machineId, range);
    return asRead(range, rows, disk, reporting ? at : null);
  }
  return yield* readStore(window, at, (range) => Effect.gen(function* () {
    const { rows, disk, latest } = yield* readHostReadings(organization.id, range, input.machineId, at);
    return asRead(range, rows, disk, latest);
  }));
});

/** CPU and memory readings for every reporting Server in the Organization, in one batched read. */
export const readOrganizationServerMeters = Effect.fn("Metrics.readOrganizationServerMeters")(function* (
  actor: Actor, input: ReadOrganizationServerMetersInput,
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "metrics:read");
  const at = yield* Clock.currentTimeMillis;
  const window = resolveRange(input, at);
  const range: StoreRange = { window, stepMs: stepFor(window) };
  const asMachineRead = (rows: readonly MetricRow[], latest: number | null): MetricRead<HostHistory> => {
    const silent = latest === null ? undefined : silentSince(latest, window, at);
    if (rows.length === 0 && (latest === null || silent !== undefined)) return { type: "not_reporting", window, at };
    return { type: "history", window, at, history: hostHistory(rows, [], { ...range, at }), ...(silent !== undefined && { silentSince: silent }) };
  };
  if (import.meta.env.DEV && (yield* AppConfig).verify.metrics) {
    const { FOURS, NORMAL, verifyServerData } = yield* Effect.promise(() => import("./metrics.verify-fixture"));
    const servers: Record<string, MetricRead<HostHistory>> = {};
    for (const machineId of [NORMAL, FOURS]) {
      const { rows, reporting } = verifyServerData(machineId, range);
      servers[machineId] = asMachineRead(rows, reporting ? at : null);
    }
    return { type: "servers", window, at, servers } satisfies OrganizationServerMetersRead;
  }
  if (!(yield* observeConfigured)) return { type: "not_configured", window, at } satisfies OrganizationServerMetersRead;
  const { rows, latestByMachine } = yield* readOrganizationHostMeterReadings(organization.id, range, at);
  const rowsByMachine = new Map<string, MetricRow[]>();
  for (const row of rows) {
    const list = rowsByMachine.get(row.machine);
    if (list) list.push(row);
    else rowsByMachine.set(row.machine, [row]);
  }
  const machineIds = new Set([...rowsByMachine.keys(), ...latestByMachine.keys()]);
  const servers: Record<string, MetricRead<HostHistory>> = {};
  for (const machineId of machineIds) {
    servers[machineId] = asMachineRead(rowsByMachine.get(machineId) ?? [], latestByMachine.get(machineId) ?? null);
  }
  return { type: "servers", window, at, servers } satisfies OrganizationServerMetersRead;
});

/** CPU and memory points for every Service running on one Server, in one batched ClickHouse query. */
export const readServerServiceUsage = Effect.fn("Metrics.readServerServiceUsage")(function* (
  actor: Actor, input: ReadServerServiceUsageInput,
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "metrics:read");
  const at = yield* Clock.currentTimeMillis;
  const window = resolveRange(input, at);
  const range: StoreRange = { window, stepMs: stepFor(window) };
  if (import.meta.env.DEV && (yield* AppConfig).verify.metrics) {
    const { verifyServiceData } = yield* Effect.promise(() => import("./metrics.verify-fixture"));
    const services: Record<string, readonly ServicePoint[]> = {};
    for (const service of ["web", "api", "worker", "postgres"] as const) {
      const { rows } = verifyServiceData(service, range);
      const here = rows.filter((row) => row.machine === input.machineId);
      if (here.length > 0) {
        services[serverServiceUsageKey("shop-production", service)] = servicePoints(here, range.window, range.stepMs);
      }
    }
    return { type: "services", window, at, stepMs: range.stepMs, services } satisfies ServerServiceUsageRead;
  }
  if (!(yield* observeConfigured)) return { type: "not_configured", window, at } satisfies ServerServiceUsageRead;
  const rows = yield* readMachineServiceRows(organization.id, range, input.machineId, null);
  const byService = new Map<string, MetricRow[]>();
  for (const row of rows) {
    const key = serverServiceUsageKey(row.namespace, row.service);
    const list = byService.get(key);
    if (list) list.push(row);
    else byService.set(key, [row]);
  }
  const services: Record<string, readonly ServicePoint[]> = {};
  for (const [key, group] of byService) {
    services[key] = servicePoints(group, range.window, range.stepMs);
  }
  return { type: "services", window, at, stepMs: range.stepMs, services } satisfies ServerServiceUsageRead;
});
