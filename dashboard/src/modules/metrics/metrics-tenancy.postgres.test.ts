import { execFile as execFileCallback } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { Effect } from "effect";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import type { AppConfig } from "#/server/config.server";
import { testConfigLayer } from "#/test/config-environment";
import { DISK_METRIC, HOST_METRICS, SERVICE_METRICS, VOLUME_METRICS, hostHistory, serviceHistory } from "./metrics-history";
import { countCrashEvents, latestReading, readCrashEvents, readDiskRows, readHostRows, readMachineServiceRows, readOrganizationHostMeterReadings, readServiceRows, readVolumeRows } from "./metrics-store.server";
import { stepFor } from "./metrics-series";
import { serviceUses } from "./metrics-summary";

const execFile = promisify(execFileCallback);
const docker = (...args: ReadonlyArray<string>) => execFile("docker", args, { maxBuffer: 10 * 1024 * 1024 });

const PASSWORD = "metrics-tenancy-test";
const container = `ployz-metrics-tenancy-${process.pid}-${randomUUID().slice(0, 8)}`;
let clickhouse = "";

const authorization = `Basic ${Buffer.from(`otel:${PASSWORD}`).toString("base64")}`;

async function send(body: string, query = "") {
  const response = await fetch(`${clickhouse}/${query}`, { method: "POST", headers: { authorization }, body });
  const text = await response.text();
  if (!response.ok) throw new Error(text);
  return text;
}

const clickhouseTime = (seconds: number) => new Date(seconds * 1000).toISOString();

const insert = (table: string, rows: ReadonlyArray<object>) =>
  send(rows.map((row) => JSON.stringify(row)).join("\n"), `?query=${encodeURIComponent(`INSERT INTO otel.${table} SETTINGS date_time_input_format = 'best_effort' FORMAT JSONEachRow`)}`);

const migrate = (env: Readonly<Record<string, string>> = {}) => execFile(process.execPath, ["scripts/observe-migrate.ts"], {
  cwd: process.cwd(),
  env: { ...process.env, OBSERVE_CLICKHOUSE_URL: clickhouse, CLICKHOUSE_USER: "otel", CLICKHOUSE_PASSWORD: PASSWORD, ...env },
});

/** The server's dates start at 18:15 UTC, inside a ten-minute slot. */
beforeAll(async () => {
  await docker("run", "--detach", "--rm", "--name", container, "--publish", "127.0.0.1::8123", "--tmpfs", "/var/lib/clickhouse:rw",
    "--env", "TZ=Asia/Kathmandu", "--env", "CLICKHOUSE_USER=otel", "--env", `CLICKHOUSE_PASSWORD=${PASSWORD}`, "--env", "CLICKHOUSE_DB=otel", "clickhouse/clickhouse-server:25.8");
  const { stdout } = await docker("port", container, "8123/tcp");
  clickhouse = `http://127.0.0.1:${stdout.trim().split("\n")[0]?.split(":").at(-1)}`;
  await vi.waitFor(async () => {
    if (!(await fetch(`${clickhouse}/ping`)).ok) throw new Error("not yet");
  }, { timeout: 60_000, interval: 1000 });
  await migrate();
  // Unmerged, the rows a read takes are the same on every run.
  await send("SYSTEM STOP MERGES");
  await seed();
}, 180_000);

afterAll(async () => {
  await docker("rm", "--force", container).catch(() => undefined);
}, 60_000);

const NAMESPACE = "shop-production";
const SERVICE = "web";
/** Both Organizations run the same Machine id, as two clusters can: only the Organization tells their rows apart. */
const MACHINE = "machine-1";
const ORGANIZATIONS = ["org-a", "org-b"] as const;
const NOW = Math.floor(Date.now() / 1000);
const FAN_MACHINE = "machine-fan";
const FAN_SERVICE = "fan";
const LOOP_SERVICE = "loop";
const LOOP_EVENTS = 590;
const PLACED_SERVICE = "placed";
/** A range that starts and ends inside a second, with a crash on its first and last millisecond and one just outside each. */
const PLACED = { from: (NOW - 200) * 1000 + 250, to: (NOW - 100) * 1000 + 750 } as const;
/** Two buckets of ten seconds that the read window below covers. */
const TIMES = [NOW - 120, NOW - 60] as const;

const VOLUME = `${NAMESPACE}_vol-data`;
const EDGE_SERVICE = "edge";
/** A minute bucket that starts before the read window's second bucket, for samples placed either side of its edges. */
const EDGE = Math.floor((NOW - 240) / 60) * 60;

const ROLL_SERVICE = "roll";
const ROLL_MACHINE = "machine-roll";
/** A minute bucket inside the read window, in which one replica gives way to the next with no overlap. */
const ROLL = Math.floor((NOW - 200) / 60) * 60;
const ROLL_MEMORY = 256;
const ROLL_MACHINE_MEMORY = 4100;

/** One Server running a Service of two Namespaces, as two Projects on one Server do. */
const SHARED_MACHINE = "machine-shared";
const OTHER_NAMESPACE = "blog-production";
const SHARED_SERVICE = "api";
const SHARED_MEMORY = { [NAMESPACE]: 300, [OTHER_NAMESPACE]: 700 } as const;

const DISK_MACHINE = "machine-disk";

/** A Server and its Service that both Organizations run, sampled every ten seconds for six whole UTC days up to `LONG_END`. */
const LONG_MACHINE = "machine-long";
const LONG_SERVICE = "long";
const LONG_VOLUME = "vol-long";
const LONG_EVERY = 10;
const DAY = 86_400;
const LONG_START = (Math.floor(NOW / DAY) - 6) * DAY;
const LONG_SAMPLES = 6 * DAY / LONG_EVERY;
const LONG_END = LONG_START + 6 * DAY - LONG_EVERY;
/** What the long Server's gauges read, and its counters grow by each second. */
const LONG_LEVEL = { "org-a": 1000, "org-b": 7000 } as const;

/** Each Organization's CPU counter grows by its own amount, so a leaked row changes the sum. */
const GROWTH = { "org-a": 10, "org-b": 500 } as const;

async function seed() {
  const resource = (org: string, extra: Readonly<Record<string, string>> = {}) => ({
    "ployz.org": org, "ployz.machine": MACHINE, "ployz.namespace": NAMESPACE, "ployz.service.name": SERVICE, "container.id": `${org}-container`, ...extra,
  });
  await insert("otel_metrics_sum", ORGANIZATIONS.flatMap((org) => TIMES.flatMap((time, index) => [
    { ResourceAttributes: resource(org), MetricName: SERVICE_METRICS.cpu, Attributes: {}, TimeUnix: clickhouseTime(time), Value: 100 + index * GROWTH[org], IsMonotonic: true },
    { ResourceAttributes: resource(org, { "container.id": "" }), MetricName: HOST_METRICS.memoryTotal, Attributes: {}, TimeUnix: clickhouseTime(time), Value: GROWTH[org] * 1e6, IsMonotonic: false },
  ])));
  await insert("otel_metrics_gauge", ORGANIZATIONS.map((org) => ({
    ResourceAttributes: { "ployz.org": org, "ployz.machine": MACHINE }, MetricName: DISK_METRIC, Attributes: { kind: "volumes" }, TimeUnix: clickhouseTime(TIMES[1]), Value: GROWTH[org],
  })));
  // One bucket of disk readings: an earlier one with images, then a newer one without them.
  const readings: [number, Record<string, number>][] = [[ROLL + 5, { total: 100, images: 60 }], [ROLL + 15, { total: 100, other: 30 }]];
  await insert("otel_metrics_gauge", readings.flatMap(([time, kinds]) => Object.entries(kinds).map(([kind, value]) => ({
    ResourceAttributes: { "ployz.org": "org-a", "ployz.machine": DISK_MACHINE }, MetricName: DISK_METRIC, Attributes: { kind }, TimeUnix: clickhouseTime(time), Value: value,
  }))));
  // Counters that fan out: a Machine of two cores, one pinned and one idle, and a Service reading two block devices.
  const counter = (index: number, grow: number) => 1000 + index * grow;
  await insert("otel_metrics_sum", TIMES.flatMap((time, index) => [
    ...[["cpu0", "user", 60], ["cpu0", "idle", 0], ["cpu1", "user", 0], ["cpu1", "idle", 60]].map(([cpu, state, grow]) => ({
      ResourceAttributes: { "ployz.org": "org-a", "ployz.machine": FAN_MACHINE }, MetricName: HOST_METRICS.cpu,
      Attributes: { cpu, state }, TimeUnix: clickhouseTime(time), Value: counter(index, Number(grow)), IsMonotonic: true,
    })),
    ...["8", "253"].map((major) => ({
      ResourceAttributes: { "ployz.org": "org-a", "ployz.machine": FAN_MACHINE, "ployz.namespace": NAMESPACE, "ployz.service.name": FAN_SERVICE, "container.id": "fan-container" },
      MetricName: SERVICE_METRICS.io, Attributes: { device_major: major, device_minor: "0", operation: "read" },
      TimeUnix: clickhouseTime(time), Value: counter(index, 60e6), IsMonotonic: true,
    })),
  ]));
  // Each Organization's managed Volume writes its own amount, read by ployzd with no container, and another Volume of
  // the Namespace writes too.
  await insert("otel_metrics_sum", ORGANIZATIONS.flatMap((org) => TIMES.flatMap((time, index) => ["vol-data", "vol-other"].map((volume) => ({
    ResourceAttributes: { "ployz.org": org, "ployz.machine": MACHINE, "service.name": "ployzd" }, MetricName: VOLUME_METRICS.write,
    Attributes: { "ployz.namespace": NAMESPACE, "ployz.volume": volume }, TimeUnix: clickhouseTime(time), Value: index * GROWTH[org] * 60e6, IsMonotonic: true,
  })))));
  // 100 bytes a second, the last scrape of one bucket a second before its edge, of the next a second after it.
  await insert("otel_metrics_sum", [-1, 1, 61, 119].map((offset) => ({
    ResourceAttributes: { "ployz.org": "org-a", "ployz.machine": MACHINE, "ployz.namespace": NAMESPACE, "ployz.service.name": EDGE_SERVICE, "container.id": "edge-container" },
    MetricName: SERVICE_METRICS.rx, Attributes: { interface: "eth0" }, TimeUnix: clickhouseTime(EDGE + offset), Value: (offset + 1) * 100, IsMonotonic: true,
  })));
  // A rollout: the old replica reports 256 for half of one bucket and its replacement 256 for the other half. Neither
  // has a limit of its own, so Docker reports the Machine's memory for both, and 0 on the old replica's last scrape. Another Organization runs a Machine of the
  // same id with a smaller total, which must not mix in.
  const replica = (container: string, offsets: readonly number[]) => offsets.flatMap((offset) => [SERVICE_METRICS.memory, SERVICE_METRICS.memoryLimit].map((metric) => ({
    ResourceAttributes: { "ployz.org": "org-a", "ployz.machine": ROLL_MACHINE, "ployz.namespace": NAMESPACE, "ployz.service.name": ROLL_SERVICE, "container.id": container },
    MetricName: metric, Attributes: {}, TimeUnix: clickhouseTime(ROLL + offset), Value: metric === SERVICE_METRICS.memory ? ROLL_MEMORY : ROLL_MACHINE_MEMORY, IsMonotonic: false,
  })));
  await insert("otel_metrics_sum", [
    ...replica("roll-old", [0, 10, 20]),
    { ResourceAttributes: { "ployz.org": "org-a", "ployz.machine": ROLL_MACHINE, "ployz.namespace": NAMESPACE, "ployz.service.name": ROLL_SERVICE, "container.id": "roll-old" }, MetricName: SERVICE_METRICS.memoryLimit, Attributes: {}, TimeUnix: clickhouseTime(ROLL + 25), Value: 0, IsMonotonic: false },
    ...replica("roll-new", [30, 40, 50]),
    ...[["org-a", ROLL_MACHINE_MEMORY], ["org-b", 99]].map(([org, total]) => ({
      ResourceAttributes: { "ployz.org": org, "ployz.machine": ROLL_MACHINE }, MetricName: HOST_METRICS.memoryTotal, Attributes: {}, TimeUnix: clickhouseTime(ROLL), Value: total, IsMonotonic: false,
    })),
  ]);
  // Two Namespaces' Services on one Server, and another Organization's on a Machine of the same id.
  await insert("otel_metrics_sum", ORGANIZATIONS.flatMap((org) => TIMES.flatMap((time, index) => ([NAMESPACE, OTHER_NAMESPACE] as const).flatMap((namespace) => [
    { metric: SERVICE_METRICS.memory, value: SHARED_MEMORY[namespace], monotonic: false },
    { metric: SERVICE_METRICS.cpu, value: 1000 + index * 60e9, monotonic: true },
  ].map(({ metric, value, monotonic }) => ({
    ResourceAttributes: { "ployz.org": org, "ployz.machine": SHARED_MACHINE, "ployz.namespace": namespace, "ployz.service.name": SHARED_SERVICE, "container.id": `${org}-${namespace}` },
    MetricName: metric, Attributes: {}, TimeUnix: clickhouseTime(time), Value: org === "org-b" ? value * 2 : value, IsMonotonic: monotonic,
  }))))));
  // One insert, so each day of an Organization is one part that holds all its series, as merged parts do.
  const long = (org: (typeof ORGANIZATIONS)[number], series: ReadonlyArray<{ metric: string; attributes?: string; container?: string; value: string; counter: boolean }>, table = "otel_metrics_sum") => send(`
    INSERT INTO otel.${table} (ResourceAttributes, MetricName, Attributes, TimeUnix, Value${table === "otel_metrics_sum" ? ", IsMonotonic" : ""})
    SELECT * FROM (${series.map(({ metric, attributes = "map()", container, value, counter }) => `
      WITH ${LONG_END} - number * ${LONG_EVERY} AS at, ${LONG_LEVEL[org]} AS level
      SELECT map('ployz.org', '${org}', 'ployz.machine', '${LONG_MACHINE}'${container === undefined ? "" : `, 'ployz.namespace', '${NAMESPACE}', 'ployz.service.name', '${LONG_SERVICE}', 'container.id', '${container}'`}),
        '${metric}', ${attributes}, toDateTime64(at, 9), toFloat64(${value})${table === "otel_metrics_sum" ? `, ${counter}` : ""}
      FROM numbers(${LONG_SAMPLES})`).join(" UNION ALL ")})
    SETTINGS max_insert_threads = 1, max_threads = 1, min_insert_block_size_rows = 10000000, min_insert_block_size_bytes = 0`);
  for (const org of ORGANIZATIONS) {
    await long(org, [
      { metric: HOST_METRICS.cpu, attributes: "map('cpu', 'cpu0', 'state', 'user')", value: "at * 0.25", counter: true },
      { metric: HOST_METRICS.cpu, attributes: "map('cpu', 'cpu0', 'state', 'idle')", value: "at * 0.75", counter: true },
      { metric: HOST_METRICS.network, attributes: "map('device', 'eth0', 'direction', 'receive')", value: "at * level", counter: true },
      { metric: HOST_METRICS.network, attributes: "map('device', 'eth0', 'direction', 'transmit')", value: "at * level * 2", counter: true },
      { metric: HOST_METRICS.memoryTotal, value: "level * 10", counter: false },
      { metric: HOST_METRICS.memoryAvailable, value: "level + if(number % 2 = 0, 1, -1)", counter: false },
      { metric: SERVICE_METRICS.memory, container: "long-1", value: "level + if(number % 2 = 0, 1, -1)", counter: false },
      { metric: SERVICE_METRICS.memoryLimit, container: "long-1", value: "if(number % 2 = 0, 0, level * 2)", counter: false },
      { metric: SERVICE_METRICS.cpu, container: "long-1", value: `(at - ${LONG_START}) * level * 1e6`, counter: true },
      { metric: SERVICE_METRICS.rx, container: "long-1", attributes: "map('interface', 'eth0')", value: "at * level", counter: true },
      { metric: SERVICE_METRICS.tx, container: "long-1", attributes: "map('interface', 'eth0')", value: "at * level * 2", counter: true },
      { metric: SERVICE_METRICS.io, container: "long-1", attributes: "map('device_major', '8', 'device_minor', '0', 'operation', 'read')", value: "at * level * 3", counter: true },
      { metric: SERVICE_METRICS.io, container: "long-1", attributes: "map('device_major', '8', 'device_minor', '0', 'operation', 'write')", value: "at * level * 4", counter: true },
      { metric: VOLUME_METRICS.write, attributes: `map('ployz.namespace', '${NAMESPACE}', 'ployz.volume', '${LONG_VOLUME}')`, value: "at * level", counter: true },
    ]);
    await long(org, [{ metric: DISK_METRIC, attributes: "map('kind', 'total')", value: "level * 10", counter: false }, { metric: DISK_METRIC, attributes: "map('kind', 'free')", value: "level", counter: false }], "otel_metrics_gauge");
  }
  // One replica exiting 1 every 6 s for the last hour, newest 10 s ago.
  await insert("otel_logs", Array.from({ length: LOOP_EVENTS }, (_, index) => ({
    Timestamp: clickhouseTime(NOW - 10 - index * 6), Body: "container exited", ResourceAttributes: { "ployz.org": "org-a", "ployz.machine": FAN_MACHINE },
    LogAttributes: {
      "ployz.namespace": NAMESPACE, "ployz.service.name": LOOP_SERVICE, "ployz.service.id": "loop-service", "container.id": "loop-container",
      "ployz.exit.reason": "exit_nonzero", "ployz.exit.code": "1", "ployz.event.id": `loop-${index}`,
    },
  })));
  await insert("otel_logs", ORGANIZATIONS.map((org) => ({
    Timestamp: clickhouseTime(TIMES[1]), Body: "container exited", ResourceAttributes: { "ployz.org": org, "ployz.machine": MACHINE },
    LogAttributes: {
      "ployz.namespace": NAMESPACE, "ployz.service.name": SERVICE, "ployz.service.id": `${org}-service`, "container.id": `${org}-container`,
      "ployz.exit.reason": "out_of_memory", "ployz.event.id": `${org}-event`,
    },
  })));
  const placed = (event: string, at: number, reasons: { readonly log?: string; readonly resource?: string }) => ({
    Timestamp: new Date(at).toISOString(), Body: "container exited",
    ResourceAttributes: {
      "ployz.org": "org-a", "ployz.machine": MACHINE, "ployz.namespace": NAMESPACE, "ployz.service.name": PLACED_SERVICE, "ployz.event.id": event, "container.id": event,
      ...(reasons.resource !== undefined && { "ployz.exit.reason": reasons.resource }),
    },
    LogAttributes: reasons.log === undefined ? {} : { "ployz.exit.reason": reasons.log },
  });
  await insert("otel_logs", [
    placed("before", PLACED.from - 1, { log: "exit_nonzero" }),
    placed("first", PLACED.from, { log: "exit_nonzero" }),
    placed("resource-only", PLACED.from + 1000, { resource: "exit_nonzero" }),
    placed("both", PLACED.from + 2000, { log: "out_of_memory", resource: "exit_nonzero" }),
    placed("emptied", PLACED.from + 3000, { log: "", resource: "exit_nonzero" }),
    placed("twice", PLACED.from + 4000, { log: "exit_nonzero" }),
    placed("twice", PLACED.from + 4000, { log: "exit_nonzero" }),
    placed("last", PLACED.to, { resource: "exit_nonzero" }),
    placed("after", PLACED.to + 1, { resource: "exit_nonzero" }),
  ]);
}

const range = { window: { from: (NOW - 300) * 1000, to: NOW * 1000 }, stepMs: 60_000 };

/** Runs a read as the session's Organization against the seeded ClickHouse. The reads never touch Postgres, so its URL is a placeholder. */
const asOrganization = <A, E>(read: Effect.Effect<A, E, AppConfig>) =>
  Effect.runPromise(read.pipe(Effect.provide(testConfigLayer({ DATABASE_URL: "postgres://unused:unused@127.0.0.1:9/unused", OBSERVE_CLICKHOUSE_URL: clickhouse, CLICKHOUSE_USER: "otel", CLICKHOUSE_PASSWORD: PASSWORD }))));

it("reads a Service's rows for the session's Organization alone when two Organizations share a namespace and Service name", async () => {
  for (const org of ORGANIZATIONS) {
    const rows = await asOrganization(readServiceRows(org, range, NAMESPACE, SERVICE));
    expect(rows.map((row) => row.series)).toEqual([`${org}-container|||`, `${org}-container|||`]);
    expect(rows.map((row) => row.value)).toEqual([100, 100 + GROWTH[org]]);
  }
  expect(await asOrganization(readServiceRows("org-c", range, NAMESPACE, SERVICE))).toEqual([]);
}, 60_000);

it("reads a Server's rows and disk for the session's Organization alone when two Organizations run a Machine of the same id", async () => {
  for (const org of ORGANIZATIONS) {
    const rows = await asOrganization(readHostRows(org, range, MACHINE));
    expect(rows.map((row) => row.value)).toEqual([GROWTH[org] * 1e6, GROWTH[org] * 1e6]);
    expect((await asOrganization(readDiskRows(org, range, MACHINE))).map((row) => row.value)).toEqual([GROWTH[org]]);
  }
  expect(await asOrganization(readHostRows("org-c", range, MACHINE))).toEqual([]);
}, 60_000);

it("reads each disk bucket from its newest reading alone", async () => {
  const rows = await asOrganization(readDiskRows("org-a", range, DISK_MACHINE));
  expect(Object.fromEntries(rows.map((row) => [row.kind, row.value]))).toEqual({ other: 30, total: 100 });
}, 60_000);

it("reads crash events for the session's Organization alone", async () => {
  for (const org of ORGANIZATIONS) {
    const crashes = await asOrganization(readCrashEvents(org, range, { namespace: NAMESPACE, service: SERVICE }));
    expect(crashes.map((crash) => [crash.container, crash.serviceId, crash.reason])).toEqual([[`${org}-container`, `${org}-service`, "out_of_memory"]]);
  }
  expect(await asOrganization(readCrashEvents("org-c", range, { namespace: NAMESPACE, service: SERVICE }))).toEqual([]);
}, 60_000);

it("reads each core's state, each block device and each interface as its own series, so growth sums across them", async () => {
  const reading = { ...range, at: NOW * 1000 };
  const host = await asOrganization(readHostRows("org-a", range, FAN_MACHINE));
  expect(new Set(host.map((row) => row.series)).size).toBe(4);
  expect(hostHistory(host, [], reading).points.map((point) => point.cpuBusy)).toEqual([0.5]);
  const service = await asOrganization(readServiceRows("org-a", range, NAMESPACE, FAN_SERVICE));
  expect(new Set(service.map((row) => row.series)).size).toBe(2);
  expect(serviceHistory(service, [], reading).points.map((point) => point.diskRead)).toEqual([2e6]);
}, 60_000);

it("keeps the newest crash events and counts every one when a replica crashes more often than the read lists", async () => {
  const hour = { window: { from: (NOW - 3600) * 1000, to: NOW * 1000 }, stepMs: 20_000 };
  const filter = { namespace: NAMESPACE, service: LOOP_SERVICE };
  const crashes = await asOrganization(readCrashEvents("org-a", hour, filter));
  expect(crashes).toHaveLength(500);
  expect(crashes.at(-1)?.at).toBe((NOW - 10) * 1000);
  expect(crashes.map((crash) => crash.at)).toEqual([...crashes.map((crash) => crash.at)].sort((left, right) => left - right));
  expect(await asOrganization(countCrashEvents("org-a", hour, filter))).toEqual({ oomKills: 0, exits: LOOP_EVENTS });
  expect(await asOrganization(countCrashEvents("org-a", hour, { ...filter, namespaces: [NAMESPACE] }))).toEqual({ oomKills: 0, exits: LOOP_EVENTS });
  expect(await asOrganization(countCrashEvents("org-a", hour, { ...filter, namespaces: ["elsewhere"] }))).toEqual({ oomKills: 0, exits: 0 });
  expect(await asOrganization(countCrashEvents("org-a", hour, { ...filter, namespaces: [] }))).toEqual({ oomKills: 0, exits: 0 });
  expect(await asOrganization(countCrashEvents("org-a", hour, { machine: "another-machine" }))).toEqual({ oomKills: 0, exits: 0 });
  expect(await asOrganization(countCrashEvents("org-b", hour, filter))).toEqual({ oomKills: 0, exits: 0 });
}, 60_000);

it("finds a crash whichever attributes hold its reason, once, to the millisecond at both ends of the range", async () => {
  const placed = { window: PLACED, stepMs: 60_000 };
  const filter = { namespace: NAMESPACE, service: PLACED_SERVICE };
  expect((await asOrganization(readCrashEvents("org-a", placed, filter))).map((crash) => [crash.container, crash.at - PLACED.from, crash.reason])).toEqual([
    ["first", 0, "exit_nonzero"],
    ["resource-only", 1000, "exit_nonzero"],
    ["both", 2000, "out_of_memory"],
    ["twice", 4000, "exit_nonzero"],
    ["last", PLACED.to - PLACED.from, "exit_nonzero"],
  ]);
  expect(await asOrganization(countCrashEvents("org-a", placed, filter))).toEqual({ oomKills: 1, exits: 4 });
  expect(await asOrganization(readCrashEvents("org-b", placed, filter))).toEqual([]);
}, 60_000);

it("reads a managed Volume's writes for the session's Organization alone, once, into the Service's disk", async () => {
  const reading = { ...range, at: NOW * 1000 };
  for (const org of ORGANIZATIONS) {
    const volumes = await asOrganization(readVolumeRows(org, range, [VOLUME]));
    expect(volumes.map((row) => [row.series, row.value])).toEqual([[VOLUME, 0], [VOLUME, GROWTH[org] * 60e6]]);
    const rows = [...await asOrganization(readServiceRows(org, range, NAMESPACE, SERVICE)), ...volumes];
    expect(serviceHistory(rows, [], reading).points.at(-1)?.diskWrite).toBe(GROWTH[org] * 1e6);
  }
  expect(await asOrganization(readVolumeRows("org-c", range, [VOLUME]))).toEqual([]);
  expect(await asOrganization(readVolumeRows("org-a", range, []))).toEqual([]);
}, 60_000);

it("divides a counter's growth by the time between its samples, so a scrape either side of a bucket edge reads the steady rate", async () => {
  const rows = await asOrganization(readServiceRows("org-a", range, NAMESPACE, EDGE_SERVICE));
  const rates = serviceHistory(rows, [], { ...range, at: NOW * 1000 }).points.map((point) => point.netIn);
  expect(rates).toHaveLength(2);
  for (const rate of rates) expect(rate).toBeCloseTo(100, 6);
}, 60_000);

it("reads a rollout with no overlap as one replica's memory, and a limit that is the Machine's memory as none", async () => {
  const rows = await asOrganization(readServiceRows("org-a", range, NAMESPACE, ROLL_SERVICE));
  const [point] = serviceHistory(rows, [], { ...range, at: NOW * 1000 }).points.filter((entry) => entry.at === ROLL * 1000);
  expect(point?.memory).toBe(ROLL_MEMORY);
  expect(point?.memoryLimit).toBeUndefined();
  expect(await asOrganization(readServiceRows("org-b", range, NAMESPACE, ROLL_SERVICE))).toEqual([]);
}, 60_000);

it("reads when a Machine or Service last sent a reading, for the session's Organization alone", async () => {
  const since = (NOW - 300) * 1000;
  expect(await asOrganization(latestReading("org-a", { machine: FAN_MACHINE }, since, range.stepMs))).toBe(TIMES[1] * 1000);
  expect(await asOrganization(latestReading("org-b", { namespace: NAMESPACE, service: SERVICE }, since, range.stepMs))).toBe(TIMES[1] * 1000);
  expect(await asOrganization(latestReading("org-c", { machine: MACHINE }, since, range.stepMs))).toBeNull();
  expect(await asOrganization(latestReading("org-a", { machine: MACHINE }, (NOW - 30) * 1000, range.stepMs))).toBeNull();
}, 60_000);

it("reads a Server's Services in the Namespaces the caller may read alone, and none of another Organization's", async () => {
  const read = (org: string, namespaces: readonly string[] | null) => asOrganization(readMachineServiceRows(org, range, SHARED_MACHINE, namespaces));
  const uses = async (namespaces: readonly string[] | null) =>
    serviceUses(await read("org-a", namespaces), range.window, range.stepMs, false, new Map()).map((use) => [use.namespace, use.service, use.memory, use.cpu]);
  expect(await uses(null)).toEqual([[OTHER_NAMESPACE, SHARED_SERVICE, 700, 1], [NAMESPACE, SHARED_SERVICE, 300, 1]]);
  expect(await uses([NAMESPACE])).toEqual([[NAMESPACE, SHARED_SERVICE, 300, 1]]);
  expect(await read("org-a", [])).toEqual([]);
  expect(await read("org-a", ["elsewhere"])).toEqual([]);
  expect(await read("org-c", null)).toEqual([]);
}, 60_000);

/** The time now, with no earlier read left for ClickHouse to answer the next from. */
const startReads = async () => {
  await send("SYSTEM DROP QUERY CONDITION CACHE");
  return (await send("SELECT toUnixTimestamp64Micro(now64(6))")).trim();
};

/** The metrics reads since `started`, each with the rows ClickHouse read for it, most first. */
const readsSince = async (started: string) => {
  // ClickHouse can answer a query before it logs its finish, but never before its start.
  await vi.waitFor(async () => {
    await send("SYSTEM FLUSH LOGS");
    const counts = await send(`SELECT countIf(type = 'QueryStart'), countIf(type = 'QueryFinish') FROM system.query_log
      WHERE query_start_time_microseconds >= fromUnixTimestamp64Micro(${started}) AND Settings['readonly'] = '2' FORMAT TSV`);
    const [begun, finished] = counts.trim().split("\t").map(Number);
    expect(begun).toBeGreaterThan(0);
    expect(finished).toBe(begun);
  }, { timeout: 10_000, interval: 100 });
  const text = await send(`SELECT read_rows, substring(query, 1, 160) FROM system.query_log WHERE type = 'QueryFinish' AND query_start_time_microseconds >= fromUnixTimestamp64Micro(${started})
    AND hasAny(tables, ['otel.otel_metrics_sum', 'otel.otel_metrics_gauge']) AND Settings['readonly'] = '2' ORDER BY read_rows DESC FORMAT TSV`);
  return text.trim().split("\n").map((line) => ({ rows: Number(line.split("\t")[0]), query: line }));
};

/** Every range starts and ends inside a ten-minute slot. */
it.each([
  { name: "one slot a bucket", days: [3.4, 5.9], stepMs: 600_000 },
  { name: "two slots a bucket", days: [1.6, 5.9], stepMs: 1_200_000 },
  { name: "a range that ended days ago", days: [0.4, 2.9], stepMs: 600_000 },
])("reads a long range from ten-minute aggregates, whole at both edges and for the session's Organization alone: $name", async ({ days: [from = 0, to = 0], stepMs }) => {
  const window = { from: (LONG_START + from * DAY) * 1000 + 123_456, to: (LONG_START + to * DAY) * 1000 + 4321 };
  expect(stepFor(window)).toBe(stepMs);
  const reading = { window, stepMs, at: window.to };
  const first = Math.floor(window.from / stepMs) * stepMs;
  const buckets = Array.from({ length: Math.floor((window.to - first) / stepMs) + 1 }, (_, index) => first + index * stepMs);
  const newest = (Math.floor(window.to / 600_000) + 1) * 600_000 - LONG_EVERY * 1000;
  const started = await startReads();
  for (const org of ORGANIZATIONS) {
    const level = LONG_LEVEL[org];
    const rate = (times: number) => expect.closeTo(level * times, 6);
    const rows = [
      ...await asOrganization(readServiceRows(org, reading, NAMESPACE, LONG_SERVICE)),
      ...await asOrganization(readVolumeRows(org, reading, [`${NAMESPACE}_${LONG_VOLUME}`])),
    ];
    expect(Math.max(...rows.map((row) => row.sampledAt))).toBe(newest);
    const { points, servers } = serviceHistory(rows, [], reading);
    expect(points.map((point) => point.at)).toEqual(buckets);
    expect(servers[0]?.gaps).toEqual([]);
    for (const point of points.slice(0, -1)) {
      expect(point).toEqual({ at: point.at, cpu: rate(0.001), memory: level, memoryLimit: level, netIn: rate(1), netOut: rate(2), diskRead: rate(3), diskWrite: rate(5) });
    }
    const host = await asOrganization(readHostRows(org, reading, LONG_MACHINE));
    const disk = await asOrganization(readDiskRows(org, reading, LONG_MACHINE));
    const hostPoints = hostHistory(host, disk, reading).points;
    expect(hostPoints.map((point) => point.at)).toEqual(buckets);
    for (const point of hostPoints.slice(0, -1)) {
      expect(point).toEqual({
        at: point.at, cpuBusy: expect.closeTo(0.25, 9), memory: { total: level * 10, available: level },
        interfaces: { eth0: { rx: rate(1), tx: rate(2) } }, disk: { total: level * 10, free: level },
      });
    }
    for (const [namespaces, services] of [[null, [LONG_SERVICE]], [[NAMESPACE], [LONG_SERVICE]], [["elsewhere"], []]] as const) {
      const uses = serviceUses(await asOrganization(readMachineServiceRows(org, reading, LONG_MACHINE, namespaces)), window, stepMs, false, new Map());
      expect(uses.map((use) => use.service)).toEqual(services);
    }
    expect(await asOrganization(latestReading(org, { machine: LONG_MACHINE }, window.from, stepMs))).toBe(LONG_END * 1000);
    expect(await asOrganization(latestReading(org, { namespace: NAMESPACE, service: LONG_SERVICE }, window.from, stepMs))).toBe(LONG_END * 1000);
    const meters = await asOrganization(readOrganizationHostMeterReadings(org, reading, window.to + 3_600_000));
    expect(meters.latestByMachine.get(LONG_MACHINE)).toBe(LONG_END * 1000);
  }
  expect(await asOrganization(readServiceRows("org-c", reading, NAMESPACE, LONG_SERVICE))).toEqual([]);
  // An expression that drifts from the projection's still answers, from raw samples. ClickHouse names the projection when any
  // part of a query used it, so one branch's drift shows only in the rows: no fewer than one series's samples.
  const oneSeries = (window.to - window.from) / 1000 / LONG_EVERY;
  expect((await readsSince(started)).filter((read) => read.rows >= oneSeries)).toEqual([]);
}, 60_000);

/** The rows ClickHouse reads for the long Server's chart over these days of its history. */
const hostRowsRead = async (from: number, to: number, stepMs = 600_000) => {
  const started = await startReads();
  await asOrganization(readHostRows("org-a", { window: { from: (LONG_START + from * DAY) * 1000, to: (LONG_START + to * DAY) * 1000 }, stepMs }, LONG_MACHINE));
  return (await readsSince(started))[0]?.rows ?? 0;
};
/** A bucket that is no whole number of slots reads raw samples. */
const RAW_STEP = 610_000;

it("reads only the days of a range that ended days ago", async () => {
  expect(await hostRowsRead(0.4, 1.9)).toBeLessThan(await hostRowsRead(0.4, 5.9));
}, 60_000);

it("reads a Server's whole history for a range that starts at 1970", async () => {
  const window = { from: 0, to: LONG_END * 1000 };
  const rows = await asOrganization(readHostRows("org-a", { window, stepMs: stepFor(window) }, LONG_MACHINE));
  expect(rows.filter((row) => row.metric === HOST_METRICS.memoryTotal).reduce((sum, row) => sum + row.samples, 0)).toBe(LONG_SAMPLES);
}, 60_000);

it("stores samples of a clock set before 1970 or after 2106", async () => {
  for (const table of ["otel_metrics_sum", "otel_metrics_gauge"]) {
    await insert(table, ["1960-01-01T00:00:00Z", "2110-01-01T00:00:00Z"].map((TimeUnix) => ({
      ResourceAttributes: { "ployz.org": "org-clock", "ployz.machine": MACHINE, "ployz.retention_days": "400" }, MetricName: SERVICE_METRICS.memory, Attributes: {}, TimeUnix, Value: 1,
    })));
    expect((await send(`SELECT count() FROM otel.${table} WHERE OrgId = 'org-clock'`)).trim()).toBe("2");
  }
}, 60_000);

it("backfills parts older than the projections once, however often the migration runs", async () => {
  const backfills = async () => (await send("SELECT table, is_done FROM system.mutations WHERE command LIKE '%MATERIALIZE PROJECTION%' ORDER BY table FORMAT TSV")).trim();
  await migrate();
  expect(await backfills()).toBe("");
  await send("SYSTEM START MERGES");
  for (const table of ["otel_metrics_sum", "otel_metrics_gauge"]) await send(`ALTER TABLE otel.${table} DROP PROJECTION ten_minutes SETTINGS mutations_sync = 2`);
  await send("SYSTEM STOP MERGES");
  await migrate();
  await migrate();
  expect(await backfills()).toBe("otel_metrics_gauge\t0\notel_metrics_sum\t0");
  await send("SYSTEM START MERGES");
  await vi.waitFor(async () => expect(await backfills()).toBe("otel_metrics_gauge\t1\notel_metrics_sum\t1"), { timeout: 30_000, interval: 200 });
  await migrate();
  expect(await backfills()).toBe("otel_metrics_gauge\t1\notel_metrics_sum\t1");
}, 90_000);

it("skips the days outside a range while parts have no projection yet", async () => {
  await send("ALTER TABLE otel.otel_metrics_sum DROP PROJECTION ten_minutes SETTINGS mutations_sync = 2");
  const [projection = ""] = /ADD PROJECTION[^;]+/.exec(await readFile("observe/clickhouse/0007_metrics_ten_minutes.sql", "utf8")) ?? [];
  await send(`ALTER TABLE otel.otel_metrics_sum ${projection}`);
  const bySample = await hostRowsRead(2.4, 2.6, RAW_STEP);
  expect(await hostRowsRead(2.4, 2.6)).toBeLessThanOrEqual(bySample);
  const dates = await send(`SELECT DISTINCT toString(toDate(toDateTime(arrayJoin([${[1, 2, 3, 3.99].map((day) => LONG_START + day * DAY).join(", ")}]))))`);
  for (const date of dates.trim().split("\n")) await send(`ALTER TABLE otel.otel_metrics_sum MATERIALIZE PROJECTION ten_minutes IN PARTITION '${date}' SETTINGS mutations_sync = 2`);
  expect(await hostRowsRead(2.4, 2.6)).toBeLessThan(bySample);
}, 90_000);

it.each([
  { name: "a query that answers neither 0 nor 1", conditions: ["SELECT 2"], error: "answered \"2\", not 0 or 1" },
  { name: "a query that answers nothing", conditions: ["SELECT 1 WHERE 0"], error: "answered \"\", not 0 or 1" },
  { name: "two queries", conditions: ["SELECT 1", "SELECT 0"], error: "2 `only when` lines" },
  { name: "no query", conditions: [""], error: "ClickHouse refused a statement" },
  { name: "a wrong answer in a file with Windows line endings", conditions: ["SELECT 2"], newline: "\r\n", error: "answered \"2\", not 0 or 1" },
])("stops the migration at a statement guarded by $name", async ({ conditions, newline = "\n", error }) => {
  const dir = await mkdtemp(join(tmpdir(), "observe-ddl-"));
  try {
    await writeFile(join(dir, "0001.sql"), [...conditions.map((query) => `-- only when: ${query}`), "SELECT 1", ";", ""].join(newline));
    await expect(migrate({ OBSERVE_DDL_DIR: dir })).rejects.toThrow(error);
  } finally {
    await rm(dir, { recursive: true });
  }
}, 60_000);
