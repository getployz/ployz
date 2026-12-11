import { execFile as execFileCallback } from "node:child_process";
import { randomUUID } from "node:crypto";
import { promisify } from "node:util";
import type { MachineId, MachineName } from "@ployz/sdk";
import { ConfigProvider, Effect, Layer } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import { InngestClient } from "#/modules/inngest/client";
import { hashEnrollmentToken } from "#/modules/machines/enrollment.server";
import { sweepServerDiskSpace } from "#/modules/machines/server-disk-space-notifications.server";
import { organizationMachine } from "#/modules/machines/tables";
import { DISK_METRIC } from "#/modules/metrics/metrics-history";
import { notification } from "#/modules/notifications/tables";
import { organization } from "#/modules/organization/tables";
import { AppConfig } from "#/server/config.server";
import { testConfigEnvironment } from "#/test/config-environment";
import { machineId } from "#/test/ids";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import { makeSecretEncryption } from "#/utils/encrypted-secret.server";

const ENCRYPTION = makeSecretEncryption("server-disk-space-test-secret");
const execFile = promisify(execFileCallback);
const docker = (...args: ReadonlyArray<string>) => execFile("docker", args, { maxBuffer: 10 * 1024 * 1024 });

const PASSWORD = "server-disk-space-test";
const container = `ployz-server-disk-${process.pid}-${randomUUID().slice(0, 8)}`;
const authorization = `Basic ${Buffer.from(`otel:${PASSWORD}`).toString("base64")}`;
let clickhouse = "";
let harness: PostgresTestHarness;

const ORG_A = "00000000-0000-4000-8000-00000000d1a1";
const ORG_B = "00000000-0000-4000-8000-00000000d1b1";
const FULL = machineId("1");
const PARTIAL = machineId("2");
const HEALTHY = machineId("3");
const UNENROLLED = machineId("4");
const NOW = Math.floor(Date.now() / 1000);
const GB = 1_000_000_000;

const inngest = new Inngest({ id: "server-disk-space-test" });
const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });

const clickhouseTime = (seconds: number) => new Date(seconds * 1000).toISOString().replace("T", " ").slice(0, 19);

async function insertDisk(rows: ReadonlyArray<{ org: string; machine: string; at: number; parts: Readonly<Record<string, number>> }>) {
  const body = rows.flatMap(({ org, machine, at, parts }) => Object.entries(parts).map(([kind, value]) => JSON.stringify({
    ResourceAttributes: { "ployz.org": org, "ployz.machine": machine }, MetricName: DISK_METRIC, Attributes: { kind }, TimeUnix: clickhouseTime(at), Value: value,
  }))).join("\n");
  const response = await fetch(`${clickhouse}/?query=${encodeURIComponent("INSERT INTO otel.otel_metrics_gauge FORMAT JSONEachRow")}`, {
    method: "POST", headers: { authorization }, body,
  });
  if (!response.ok) throw new Error(await response.text());
}

beforeAll(async () => {
  await docker("run", "--detach", "--rm", "--name", container, "--publish", "127.0.0.1::8123", "--tmpfs", "/var/lib/clickhouse:rw",
    "--env", "CLICKHOUSE_USER=otel", "--env", `CLICKHOUSE_PASSWORD=${PASSWORD}`, "--env", "CLICKHOUSE_DB=otel", "clickhouse/clickhouse-server:25.8");
  const { stdout } = await docker("port", container, "8123/tcp");
  clickhouse = `http://127.0.0.1:${stdout.trim().split("\n")[0]?.split(":").at(-1)}`;
  await vi.waitFor(async () => {
    if (!(await fetch(`${clickhouse}/ping`)).ok) throw new Error("not yet");
  }, { timeout: 60_000, interval: 1000 });
  await execFile(process.execPath, ["scripts/observe-migrate.ts"], {
    cwd: process.cwd(),
    env: { ...process.env, OBSERVE_CLICKHOUSE_URL: clickhouse, CLICKHOUSE_USER: "otel", CLICKHOUSE_PASSWORD: PASSWORD },
  });
  harness = await startPostgresTestHarness();
  await harness.db.insert(organization).values([{ id: ORG_A, name: "Acme", slug: "acme" }, { id: ORG_B, name: "Bolt", slug: "bolt" }]);
  const enrolled = (organizationId: string, id: MachineId, name: MachineName) => ({
    organizationId, machineId: id, clusterKey: hashEnrollmentToken(`ppair_${organizationId}`), encryptedCapability: ENCRYPTION.encrypt("cap"), machineName: name,
    observeSeenAt: new Date(NOW * 1000),
  });
  await harness.db.insert(organizationMachine).values([
    enrolled(ORG_A, FULL, "fra-1"), enrolled(ORG_A, PARTIAL, "fra-2"), enrolled(ORG_A, HEALTHY, "fra-3"), enrolled(ORG_B, HEALTHY, "ber-1"),
  ]);
  await insertDisk([
    { org: ORG_A, machine: FULL, at: NOW - 600, parts: { total: 100 * GB, free: 50 * GB } },
    { org: ORG_A, machine: FULL, at: NOW - 60, parts: { total: 100 * GB, free: 4 * GB, images: 30 * GB } },
    { org: ORG_A, machine: PARTIAL, at: NOW - 600, parts: { total: 100 * GB, free: 50 * GB } },
    { org: ORG_A, machine: PARTIAL, at: NOW - 60, parts: { total: 100 * GB } },
    { org: ORG_A, machine: HEALTHY, at: NOW - 60, parts: { total: 100 * GB, free: 50 * GB } },
    { org: ORG_A, machine: UNENROLLED, at: NOW - 60, parts: { total: 100 * GB, free: 1 * GB } },
    { org: ORG_B, machine: FULL, at: NOW - 60, parts: { total: 100 * GB, free: 1 * GB } },
    { org: ORG_B, machine: HEALTHY, at: NOW - 60, parts: { total: 100 * GB, free: 50 * GB } },
  ]);
}, 180_000);

afterAll(async () => {
  await harness?.stop();
  await docker("rm", "--force", container).catch(() => undefined);
}, 60_000);

it("alerts only on an enrolled Server whose newest emission reads full, in its own Organization", async () => {
  const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
    env: {
      ...testConfigEnvironment(), APP_URL: "https://cloud.example.com", DATABASE_URL: harness.databaseUrl,
      OBSERVE_CLICKHOUSE_URL: clickhouse, CLICKHOUSE_USER: "otel", CLICKHOUSE_PASSWORD: PASSWORD,
    },
  }))));
  const sweep = () => harness.runEffect(sweepServerDiskSpace(new Date(NOW * 1000)).pipe(
    Effect.provide(config),
    Effect.provideService(InngestClient, inngest),
  ));

  expect(await sweep()).toEqual({ emitted: 1, resolved: 0 });
  const rows = await harness.db.select().from(notification);
  expect(rows).toMatchObject([{
    organizationId: ORG_A,
    kind: "server-disk-space",
    severity: "destructive",
    title: "fra-1's disk is 96% full",
    resourceId: FULL,
  }]);
  expect(send).toHaveBeenCalledTimes(1);

  expect(await sweep()).toEqual({ emitted: 0, resolved: 0 });
});
