import type { RuntimeView, SubsystemHealth } from "@ployz/sdk";
import { and, eq } from "drizzle-orm";
import { ConfigProvider, Effect, Layer } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { organizationClusterDomain } from "#/modules/cluster-domain/tables";
import { InngestClient } from "#/modules/inngest/client";
import { user } from "#/modules/identity/tables";
import { hashEnrollmentToken } from "#/modules/machines/enrollment.server";
import { syncServerDiskSpaceNotifications } from "#/modules/machines/server-disk-space-notifications.server";
import {
  SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS,
  sweepSilentServers,
  syncServerOfflineNotifications,
} from "#/modules/machines/server-offline-notifications.server";
import { organizationMachine } from "#/modules/machines/tables";
import { mailOpenedIncident } from "#/modules/notifications/incident-mail.server";
import { emitNotification, listInboxNotifications } from "#/modules/notifications/notifications.server";
import {
  getNotificationSettings,
  setNotificationChannel,
  setNotificationInApp,
  unsubscribe,
} from "#/modules/notifications/preferences.server";
import { notification, notificationPreference, notificationReceipt } from "#/modules/notifications/tables";
import { recordMachineSeen } from "#/modules/observe-ingest/otlp.server";
import { member, organization } from "#/modules/organization/tables";
import { machineFixture, machineRowFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { organizationPairing } from "#/modules/runtime/tables";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { testConfigEnvironment } from "#/test/config-environment";
import { machineId } from "#/test/ids";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import { makeSecretEncryption, SecretEncryption } from "#/utils/encrypted-secret.server";

const ORG_ID = "00000000-0000-4000-8000-00000000e101";
const MACHINE_1 = machineId("1");
const MACHINE_2 = machineId("2");
const MACHINE_3 = machineId("3");
const ENCRYPTION = makeSecretEncryption("pr4-notifications-test-secret");
const PAIRING_SECRET = "ppair_pr4_test_secret";
const CLUSTER_KEY = hashEnrollmentToken(PAIRING_SECRET);
const STALE_CLUSTER_KEY = hashEnrollmentToken("ppair_pr4_stale_secret");

let harness: PostgresTestHarness;
let adaId: string;

const inngest = new Inngest({ id: "pr4-notifications-postgres-test" });
const send = vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });
const sentIds = () => send.mock.calls.flatMap(([payload]) => (Array.isArray(payload) ? payload : [payload])).map((event) => event.id);

const run = <A, E>(effect: Effect.Effect<A, E, Database | AppConfig | InngestClient | SecretEncryption>) => {
  const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
    env: { ...testConfigEnvironment(), APP_URL: "https://cloud.example.com", DATABASE_URL: harness.databaseUrl },
  }))));
  return harness.runEffect(effect.pipe(
    Effect.provide(config),
    Effect.provideService(InngestClient, inngest),
    Effect.provideService(SecretEncryption, ENCRYPTION),
  ));
};

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  const [ada] = await harness.db.insert(user).values({ email: "ada@pr4.test", name: "Ada Lovelace" }).returning({ id: user.id });
  if (ada === undefined) throw new Error("expected user");
  adaId = ada.id;
  await harness.db.insert(organization).values({ id: ORG_ID, name: "Acme", slug: "acme" });
  await harness.db.insert(member).values({ userId: adaId, organizationId: ORG_ID, role: "owner" });
}, 60_000);

afterAll(async () => {
  await harness?.stop();
});

beforeEach(async () => {
  await harness.db.delete(notificationReceipt);
  await harness.db.delete(notification);
  await harness.db.delete(notificationPreference);
  await harness.db.delete(organizationClusterDomain);
  await harness.db.delete(organizationMachine);
  await harness.db.delete(organizationPairing);
});

describe("PR-4 preferences and check constraints", () => {
  it("persists In-app and Email preferences and email unsubscribe for the infrastructure notification types", async () => {
    const types = ["server-offline", "domain-attention", "volume-space", "server-disk-space"] as const;
    const initial = await run(getNotificationSettings({ userId: adaId }));
    for (const type of types) {
      expect(initial.inApp[type]).toBe(true);
      expect(initial.channels[type]).toBe("email");
    }

    await run(setNotificationInApp(adaId, "server-offline", false));
    await run(setNotificationChannel(adaId, "domain-attention", "none"));
    await run(unsubscribe({ userId: adaId, type: "volume-space" }));

    const updated = await run(getNotificationSettings({ userId: adaId }));
    expect(updated.inApp["server-offline"]).toBe(false);
    expect(updated.channels["server-offline"]).toBe("email");
    expect(updated.inApp["domain-attention"]).toBe(true);
    expect(updated.channels["domain-attention"]).toBe("none");
    expect(updated.inApp["volume-space"]).toBe(true);
    expect(updated.channels["volume-space"]).toBe("none");
  });
});

describe("server-offline producer", () => {
  it("opens, deduplicates, ignores incomplete rows, respects pairing generation, and auto-resolves on runtime reconnect", async () => {
    const t1 = new Date("2026-10-15T10:00:00Z");
    const t2 = new Date("2026-10-15T10:01:00Z");
    const t3 = new Date("2026-10-15T10:02:00Z");
    const fra1 = machineFixture(MACHINE_1, "fra-1");
    const fra2 = machineFixture(MACHINE_2, "fra-2");

    await harness.db.insert(organizationMachine).values([
      {
        organizationId: ORG_ID,
        machineId: MACHINE_1,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-1"),
        machineName: "fra-1",
      },
      {
        organizationId: ORG_ID,
        machineId: MACHINE_2,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-2"),
        machineName: "fra-2",
      },
    ]);

    await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [machineRowFixture({ machine: fra2, membership: "down" })],
      incomplete: [{ kind: "machine", key: MACHINE_2 }],
    }, { generation: CLUSTER_KEY, now: t1 }));
    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t1));
    expect(feed.active).toHaveLength(0);

    await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [machineRowFixture({ machine: fra2, membership: "down" })],
      incomplete: [],
    }, { generation: STALE_CLUSTER_KEY, now: t1 }));
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t1));
    expect(feed.active).toHaveLength(0);

    const first = await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [
        machineRowFixture({ machine: fra1, membership: "up", heard: "answered" }),
        machineRowFixture({ machine: fra2, membership: "down", heard: "answered" }),
      ],
      incomplete: [],
    }, { generation: CLUSTER_KEY, now: t1 }));
    expect(first).toEqual({ emitted: 1, resolved: 0 });

    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t1));
    expect(feed.active).toHaveLength(1);
    expect(feed.active[0]).toMatchObject({
      kind: "server-offline",
      severity: "destructive",
      title: "fra-2 is offline",
      count: 1,
      target: { kind: "server", organizationSlug: "acme", machineId: MACHINE_2 },
    });
    expect(sentIds()).toContain(`notification-opened-${feed.active[0]?.id}`);
    const firstId = feed.active[0]?.id;

    const repeat = await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [
        machineRowFixture({ machine: fra1, membership: "up", heard: "answered" }),
        machineRowFixture({ machine: fra2, membership: "down", heard: "answered" }),
      ],
      incomplete: [],
    }, { generation: CLUSTER_KEY, now: t2 }));
    expect(repeat).toEqual({ emitted: 0, resolved: 0 });

    const recovered = await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [
        machineRowFixture({ machine: fra1, membership: "up", heard: "answered" }),
        machineRowFixture({ machine: fra2, membership: "up", heard: "answered" }),
      ],
      incomplete: [],
    }, { generation: CLUSTER_KEY, now: t3 }));
    expect(recovered).toEqual({ emitted: 0, resolved: 1 });

    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t3));
    expect(feed.active).toHaveLength(0);
    expect(feed.resolved).toHaveLength(1);
    expect(feed.resolved[0]?.id).toBe(firstId);
  });

  it("opens a warning when a Server's storage stops answering, keeps it while it hangs, resolves it once storage answers or health goes absent, and never hides a silent Server", async () => {
    const t0 = new Date("2026-10-15T10:00:00Z");
    const t1 = new Date("2026-10-15T10:01:00Z");
    const tSilent = new Date(t0.getTime() + SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS + 60_000);
    const t2 = new Date(tSilent.getTime() + 60_000);
    const withStorage = (id: typeof MACHINE_1, name: string, storage: SubsystemHealth | undefined) => {
      const machine = machineFixture(id, name);
      return machineRowFixture({
        membership: "up",
        heard: "answered",
        machine: { ...machine, runtime: { ...machine.runtime, ...(storage && { health: { storage } }) } },
      });
    };
    const wedged = { state: "wedged", since_unix_seconds: t0.getTime() / 1000, command: "zfs list" } as const;
    const stuck = { state: "stuck_in_kernel", since_unix_seconds: t0.getTime() / 1000, command: "zfs list" } as const;

    await harness.db.insert(organizationMachine).values([MACHINE_1, MACHINE_2].map((machineId, index) => ({
      organizationId: ORG_ID,
      machineId,
      clusterKey: CLUSTER_KEY,
      encryptedCapability: ENCRYPTION.encrypt(`cap-${index + 1}`),
      machineName: `fra-${index + 1}`,
      observeSeenAt: t0,
    })));

    const sync = (rows: RuntimeView["machines"], now: Date) =>
      run(syncServerOfflineNotifications(ORG_ID, { machines: rows, incomplete: [] }, { generation: CLUSTER_KEY, now }));

    expect(await sync([withStorage(MACHINE_1, "fra-1", wedged), withStorage(MACHINE_2, "fra-2", stuck)], t0)).toEqual({ emitted: 2, resolved: 0 });
    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t0));
    expect(feed.active.map(({ kind, severity, title, target }) => ({ kind, severity, title, target })).sort((a, b) => a.title.localeCompare(b.title))).toEqual([
      { kind: "server-offline", severity: "warning", title: "fra-1 is degraded", target: { kind: "server", organizationSlug: "acme", machineId: MACHINE_1 } },
      { kind: "server-offline", severity: "warning", title: "fra-2 is degraded", target: { kind: "server", organizationSlug: "acme", machineId: MACHINE_2 } },
    ]);

    expect(await sync([withStorage(MACHINE_1, "fra-1", wedged), withStorage(MACHINE_2, "fra-2", wedged)], t1)).toEqual({ emitted: 0, resolved: 0 });

    const sentBefore = sentIds().length;
    expect(await run(sweepSilentServers(tSilent))).toBe(2);
    expect(sentIds().slice(sentBefore).filter((id) => id?.startsWith("notification-opened-"))).toHaveLength(2);
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, tSilent));
    expect(feed.active.map((item) => item.title).sort()).toEqual([
      "fra-1 is degraded",
      "fra-1 is offline",
      "fra-2 is degraded",
      "fra-2 is offline",
    ]);

    expect(await sync([withStorage(MACHINE_1, "fra-1", { state: "ok" }), withStorage(MACHINE_2, "fra-2", undefined)], t2)).toEqual({ emitted: 0, resolved: 4 });
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t2));
    expect(feed.active).toHaveLength(0);
  });

  it("opens on missed heartbeats past threshold, skips duplicating runtime alerts, and auto-resolves on heartbeat recovery", async () => {
    const t0 = new Date("2026-10-15T10:00:00Z");
    const tSilent = new Date(t0.getTime() + SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS + 60_000);

    await harness.db.insert(organizationMachine).values([
      {
        organizationId: ORG_ID,
        machineId: MACHINE_1,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-1"),
        machineName: "fra-1",
        observeSeenAt: t0,
      },
      {
        organizationId: ORG_ID,
        machineId: MACHINE_2,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-2"),
        machineName: "fra-2",
        observeSeenAt: t0,
      },
    ]);

    await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [machineRowFixture({ machine: machineFixture(MACHINE_2, "fra-2"), membership: "down" })],
      incomplete: [],
    }, t0));

    expect(await run(sweepSilentServers(new Date(t0.getTime() + 60_000)))).toBe(0);
    expect(await run(sweepSilentServers(tSilent))).toBe(1);
    expect(await run(sweepSilentServers(new Date(tSilent.getTime() + 60_000)))).toBe(0);

    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, tSilent));
    expect(feed.active.map((item) => item.title).sort()).toEqual(["fra-1 is offline", "fra-2 is offline"]);

    await run(recordMachineSeen({ organizationId: ORG_ID, machineId: MACHINE_1 }));
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active.map((item) => item.title)).toEqual(["fra-2 is offline"]);
    expect(feed.resolved).toHaveLength(1);
  });

  it("unifies runtime watch and heartbeat alerts under one dedupeKey so online clears heartbeat alerts and offline updates in place", async () => {
    const t0 = new Date("2026-10-15T10:00:00Z");
    const tSilent = new Date(t0.getTime() + SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS + 60_000);
    const tSync = new Date(tSilent.getTime() + 30_000);
    const tRecover = new Date(tSync.getTime() + 30_000);

    await harness.db.insert(organizationMachine).values([
      {
        organizationId: ORG_ID,
        machineId: MACHINE_1,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-1"),
        machineName: "fra-1",
        observeSeenAt: t0,
      },
      {
        organizationId: ORG_ID,
        machineId: MACHINE_2,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-2"),
        machineName: "fra-2",
        observeSeenAt: t0,
      },
    ]);

    expect(await run(sweepSilentServers(tSilent))).toBe(2);
    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, tSilent));
    expect(feed.active).toHaveLength(2);
    const fra1HeartbeatId = feed.active.find((item) => item.title === "fra-1 is offline")?.id;
    const fra2HeartbeatId = feed.active.find((item) => item.title === "fra-2 is offline")?.id;
    if (fra1HeartbeatId === undefined || fra2HeartbeatId === undefined) {
      throw new Error("expected heartbeat notification ids");
    }

    const synced = await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [
        machineRowFixture({ machine: machineFixture(MACHINE_1, "fra-1"), membership: "up", heard: "answered" }),
        machineRowFixture({ machine: machineFixture(MACHINE_2, "fra-2"), membership: "down", heard: "answered" }),
      ],
      incomplete: [],
    }, { generation: CLUSTER_KEY, now: tSync }));
    expect(synced).toEqual({ emitted: 1, resolved: 1 });

    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, tSync));
    expect(feed.active).toHaveLength(1);
    expect(feed.active[0]).toMatchObject({
      id: fra2HeartbeatId,
      title: "fra-2 is offline",
      body: "This server stopped answering cluster gossip.",
      count: 1,
    });
    expect(feed.resolved).toHaveLength(1);
    expect(feed.resolved[0]?.id).toBe(fra1HeartbeatId);

    await run(recordMachineSeen({ organizationId: ORG_ID, machineId: MACHINE_2 }));
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, tRecover));
    expect(feed.active).toHaveLength(0);
    expect(feed.resolved.map((item) => item.id).sort()).toEqual([fra1HeartbeatId, fra2HeartbeatId].sort());
  });

  it("sweeps silent servers in a single bounded set-based INSERT ordered by oldest heartbeat first", async () => {
    const t0 = new Date("2026-10-15T10:00:00Z");
    const tSilent = new Date(t0.getTime() + SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS + 60_000);

    await harness.db.insert(organizationMachine).values([
      {
        organizationId: ORG_ID,
        machineId: MACHINE_1,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-1"),
        machineName: "fra-1",
        observeSeenAt: t0,
      },
      {
        organizationId: ORG_ID,
        machineId: MACHINE_2,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-2"),
        machineName: "fra-2",
        observeSeenAt: new Date(t0.getTime() + 10_000),
      },
      {
        organizationId: ORG_ID,
        machineId: MACHINE_3,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-3"),
        machineName: null,
        observeSeenAt: new Date(t0.getTime() + 20_000),
      },
    ]);

    let executeCalls = 0;
    const countLayer = Layer.effect(
      Database,
      Effect.gen(function* () {
        const base = yield* Database;
        const originalExecute = base.drizzle.execute.bind(base.drizzle);
        const executeSpy = vi.spyOn(base.drizzle, "execute").mockImplementation((...args) => {
          executeCalls += 1;
          return originalExecute(...args);
        });
        yield* Effect.addFinalizer(() => Effect.sync(() => { executeSpy.mockRestore(); }));
        return base;
      }),
    );

    const firstBatch = await run(Effect.scoped(
      sweepSilentServers(tSilent, SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS, 2).pipe(Effect.provide(countLayer)),
    ));
    expect(firstBatch).toBe(2);
    expect(executeCalls).toBe(1);

    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, tSilent));
    expect(feed.active.map((item) => item.title).sort()).toEqual(["fra-1 is offline", "fra-2 is offline"]);

    const secondBatch = await run(sweepSilentServers(tSilent, SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS, 2));
    expect(secondBatch).toBe(1);

    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, tSilent));
    expect(feed.active.map((item) => item.title).sort()).toEqual([`${MACHINE_3} is offline`, "fra-1 is offline", "fra-2 is offline"]);
    expect(feed.active.find((item) => item.title === `${MACHINE_3} is offline`)?.target).toEqual({
      kind: "server",
      organizationSlug: "acme",
      machineId: MACHINE_3,
    });

    expect(await run(sweepSilentServers(tSilent, SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS, 2))).toBe(0);
  });

  it("does not duplicate legacy server-offline:heartbeat rows and resolves them via runtime watch or heartbeat recovery", async () => {
    const t0 = new Date("2026-10-15T10:00:00Z");
    const tSilent = new Date(t0.getTime() + SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS + 60_000);
    const tSync = new Date(tSilent.getTime() + 30_000);
    const tRecover = new Date(tSync.getTime() + 30_000);

    await harness.db.insert(organizationMachine).values([
      {
        organizationId: ORG_ID,
        machineId: MACHINE_1,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-1"),
        machineName: "fra-1",
        observeSeenAt: t0,
      },
      {
        organizationId: ORG_ID,
        machineId: MACHINE_2,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-2"),
        machineName: "fra-2",
        observeSeenAt: t0,
      },
      {
        organizationId: ORG_ID,
        machineId: MACHINE_3,
        clusterKey: CLUSTER_KEY,
        encryptedCapability: ENCRYPTION.encrypt("cap-3"),
        machineName: "fra-3",
        observeSeenAt: t0,
      },
    ]);

    for (const [id, name] of [[MACHINE_1, "fra-1"], [MACHINE_2, "fra-2"], [MACHINE_3, "fra-3"]] as const) {
      await run(emitNotification({
        organizationId: ORG_ID,
        kind: "server-offline",
        dedupeKey: `server-offline:heartbeat:${id}`,
        severity: "destructive",
        title: `${name} is offline`,
        body: "This server hasn't sent a heartbeat recently.",
        target: { kind: "server", organizationSlug: "acme", machineId: id },
        resourceKind: "server",
        resourceId: id,
        now: tSilent,
      }));
    }

    expect(await run(sweepSilentServers(tSilent))).toBe(0);

    const synced = await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [
        machineRowFixture({ machine: machineFixture(MACHINE_1, "fra-1"), membership: "up", heard: "answered" }),
        machineRowFixture({ machine: machineFixture(MACHINE_2, "fra-2"), membership: "down", heard: "answered" }),
      ],
      incomplete: [],
    }, { generation: CLUSTER_KEY, now: tSync }));
    expect(synced).toEqual({ emitted: 1, resolved: 1 });

    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, tSync));
    expect(feed.active.map((item) => item.title).sort()).toEqual(["fra-2 is offline", "fra-3 is offline"]);
    expect(feed.active.find((item) => item.title === "fra-2 is offline")?.body).toBe("This server stopped answering cluster gossip.");

    await run(recordMachineSeen({ organizationId: ORG_ID, machineId: MACHINE_3 }));
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, tRecover));
    expect(feed.active.map((item) => item.title)).toEqual(["fra-2 is offline"]);

    const remainingActive = await harness.db.select().from(notification).where(and(
      eq(notification.organizationId, ORG_ID),
      eq(notification.status, "active"),
    ));
    expect(remainingActive.map((row) => row.dedupeKey)).toEqual([`server-offline:${MACHINE_2}`]);
  });

});

describe("server-disk-space producer and incident email", () => {
  const GB = 1_000_000_000;
  const disk = (usedGb: number) => [{ machineId: MACHINE_1, name: "fra-1", totalBytes: 100 * GB, freeBytes: (100 - usedGb) * GB }];
  const sync = (usedGb: number, now: Date) => run(syncServerDiskSpaceNotifications(ORG_ID, "acme", disk(usedGb), now));
  const feed = () => run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));

  it("opens at 90%, escalates at 95%, holds until below 80%, and emails each opened incident once", async () => {
    send.mockClear();
    const opened = new Date("2026-12-11T10:00:00Z");
    expect(await sync(89, opened)).toEqual({ emitted: 0, resolved: 0 });
    expect(await sync(90, opened)).toEqual({ emitted: 1, resolved: 0 });
    const [alert] = (await feed()).active;
    expect(alert).toMatchObject({
      kind: "server-disk-space",
      severity: "warning",
      title: "fra-1's disk is 90% full",
      body: "90 GB of 100 GB used.",
      target: { kind: "server", organizationSlug: "acme", machineId: MACHINE_1 },
    });
    if (alert === undefined) throw new Error("expected an alert");
    expect(sentIds()).toEqual([`notification-opened-${alert.id}`]);

    expect(await sync(96, opened)).toEqual({ emitted: 1, resolved: 0 });
    expect(await sync(85, opened)).toEqual({ emitted: 0, resolved: 0 });
    expect((await feed()).active).toMatchObject([{ id: alert.id, severity: "destructive", title: "fra-1's disk is 96% full" }]);
    expect(sentIds()).toHaveLength(1);

    send.mockClear();
    const key = `mail-incident:server-disk-space:${MACHINE_1}`;
    expect(await run(mailOpenedIncident(alert.id, opened))).toBe(1);
    expect(send.mock.calls[0]?.[0]).toMatchObject({ name: "mail/send", data: { to: "ada@pr4.test", subject: "fra-1's disk is 96% full in Acme" } });

    const resolvedAt = new Date("2026-12-11T10:01:00Z");
    expect(await sync(79, resolvedAt)).toEqual({ emitted: 0, resolved: 1 });
    expect(await run(mailOpenedIncident(alert.id, resolvedAt))).toBe(0);

    const reopened = new Date("2026-12-11T10:30:00Z");
    expect(await sync(91, reopened)).toEqual({ emitted: 1, resolved: 0 });
    const [again] = (await feed()).active;
    if (again === undefined) throw new Error("expected a reopened alert");
    expect(again.id).not.toBe(alert.id);
    expect(await run(mailOpenedIncident(again.id, reopened))).toBe(1);

    const nextHour = new Date("2026-12-11T11:05:00Z");
    expect(await run(mailOpenedIncident(again.id, nextHour))).toBe(1);
    const mailIds = sentIds().filter((id) => id?.startsWith("mail-"));
    expect(mailIds).toEqual([
      `${key}:${Math.floor(opened.getTime() / 3_600_000)}:${adaId}`,
      `${key}:${Math.floor(opened.getTime() / 3_600_000)}:${adaId}`,
      `${key}:${Math.floor(nextHour.getTime() / 3_600_000)}:${adaId}`,
    ]);

    await run(unsubscribe({ userId: adaId, type: "server-disk-space" }));
    expect(await run(mailOpenedIncident(again.id, nextHour))).toBe(0);
  });
});

describe("healthy tick performance (zero write queries to notification)", () => {
  it("performs zero write queries to notification across healthy heartbeat and runtime ticks", async () => {
    const now = new Date("2026-10-15T12:00:00Z");
    await harness.db.insert(organizationMachine).values({
      organizationId: ORG_ID,
      machineId: MACHINE_1,
      clusterKey: CLUSTER_KEY,
      encryptedCapability: ENCRYPTION.encrypt("cap-1"),
      machineName: "fra-1",
      observeSeenAt: now,
    });

    const notificationWrites: string[] = [];
    const inspectWrite = (text: string) => {
      if (/\b(?:insert\s+into|update|delete\s+from)\s+"?notification\b/iu.test(text)) {
        notificationWrites.push(text);
      }
    };
    const spyLayer = Layer.effect(
      Database,
      Effect.gen(function* () {
        const base = yield* Database;
        const originalExecute = base.drizzle.execute.bind(base.drizzle);
        const executeSpy = vi.spyOn(base.drizzle, "execute").mockImplementation((...args) => {
          inspectWrite(JSON.stringify(args[0] ?? ""));
          return originalExecute(...args);
        });
        const originalInsert = base.drizzle.insert.bind(base.drizzle);
        const insertSpy = vi.spyOn(base.drizzle, "insert").mockImplementation((table) => {
          if (table === notification) notificationWrites.push("drizzle.insert(notification)");
          return originalInsert(table);
        });
        const originalUpdate = base.drizzle.update.bind(base.drizzle);
        const updateSpy = vi.spyOn(base.drizzle, "update").mockImplementation((table) => {
          if (table === notification) notificationWrites.push("drizzle.update(notification)");
          return originalUpdate(table);
        });
        const originalDelete = base.drizzle.delete.bind(base.drizzle);
        const deleteSpy = vi.spyOn(base.drizzle, "delete").mockImplementation((table) => {
          if (table === notification) notificationWrites.push("drizzle.delete(notification)");
          return originalDelete(table);
        });
        yield* Effect.addFinalizer(() => Effect.sync(() => {
          executeSpy.mockRestore();
          insertSpy.mockRestore();
          updateSpy.mockRestore();
          deleteSpy.mockRestore();
        }));
        return base;
      }),
    );

    const runWithSpy = <A, E>(effect: Effect.Effect<A, E, Database | AppConfig | InngestClient | SecretEncryption>) =>
      run(Effect.scoped(effect.pipe(Effect.provide(spyLayer))));

    const healthyMachines = {
      machines: [machineRowFixture({ machine: machineFixture(MACHINE_1, "fra-1"), membership: "up", heard: "answered" })],
      incomplete: [],
    };

    const startMs = performance.now();
    for (let i = 0; i < 20; i += 1) {
      await runWithSpy(syncServerOfflineNotifications(ORG_ID, healthyMachines, { generation: CLUSTER_KEY, now }));
      await runWithSpy(recordMachineSeen({ organizationId: ORG_ID, machineId: MACHINE_1 }));
    }
    const elapsedMs = performance.now() - startMs;

    expect(notificationWrites, `unexpected notification writes on healthy ticks: ${notificationWrites.join("\n")}`).toEqual([]);
    expect(elapsedMs).toBeLessThan(10_000);
    expect(await run(sweepSilentServers(now))).toBe(0);
    expect(await harness.db.select().from(notification).where(eq(notification.organizationId, ORG_ID))).toHaveLength(0);

  });
});
