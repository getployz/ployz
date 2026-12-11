import { randomUUID } from "node:crypto";
import { signedVersions } from "#/test/signed-versions";
import type { DomainRow, EnvironmentSummary, RuntimeView, SubsystemHealth } from "@ployz/sdk";
import { and, eq, sql } from "drizzle-orm";
import { ConfigProvider, Effect, Layer } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { callStore } from "#/modules/config-store/config-store.server";
import { resolveCleanDeployNotifications } from "#/modules/config-store/deploy-failed-mail.server";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { organizationClusterDomain } from "#/modules/cluster-domain/tables";
import {
  sweepServiceDomainNotifications,
  syncServiceDomainNotifications,
} from "#/modules/cluster-domain/domain-attention-notifications.server";
import { InngestClient } from "#/modules/inngest/client";
import { user } from "#/modules/identity/tables";
import { hashEnrollmentToken } from "#/modules/machines/enrollment.server";
import { dropRemovedServer } from "#/modules/machines/pairing-release.server";
import { forgetCluster, seeCluster } from "#/modules/machines/pairing-removal.server";
import { syncServerDiskSpaceNotifications } from "#/modules/machines/server-disk-space-notifications.server";
import {
  SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS,
  sweepSilentServers,
  syncServerOfflineNotifications,
} from "#/modules/machines/server-offline-notifications.server";
import { organizationMachine } from "#/modules/machines/tables";
import { mailOpenedIncident } from "#/modules/notifications/incident-mail.server";
import { emitNotification, listInboxNotifications } from "#/modules/notifications/notifications.server";
import { classifySpace } from "#/modules/notifications/space-bands";
import {
  getNotificationSettings,
  setNotificationChannel,
  setNotificationInApp,
  unsubscribe,
} from "#/modules/notifications/preferences.server";
import { notification, notificationPreference, notificationReceipt } from "#/modules/notifications/tables";
import { recordMachineSeen } from "#/modules/observe-ingest/otlp.server";
import { permissionsOf } from "#/modules/organization/permissions";
import { member, organization } from "#/modules/organization/tables";
import { dockerVolumeName } from "#/modules/runtime/naming";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import {
  certificateFixture,
  machineFixture,
  machineRowFixture,
  runtimeViewFixture,
  volumeFixture,
} from "#/modules/runtime/runtime-rows.test-fixture";
import { organizationPairing } from "#/modules/runtime/tables";
import { syncVolumeSpaceNotifications } from "#/modules/volumes/volume-space-notifications.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { testConfigEnvironment } from "#/test/config-environment";
import { machineId } from "#/test/ids";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import { enrollStoreServer, seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";
import { makeSecretEncryption, SecretEncryption } from "#/utils/encrypted-secret.server";

const ORG_ID = "00000000-0000-4000-8000-00000000e101";
const ENV_ID = "00000000-0000-4000-8000-00000000e201";
const SERVICE_ID = "00000000-0000-4000-8000-00000000e301";
const VOLUME_ID = "00000000-0000-4000-8000-00000000e401";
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

const envSummary: Pick<EnvironmentSummary, "id" | "project" | "name"> = {
  id: ENV_ID,
  project: "shop",
  name: "production",
};

const provisionedVolume = (
  usedBytes: number,
  boundBytes: number,
  options: { readonly machine?: typeof MACHINE_1; readonly name?: string; readonly role?: "writer" | "slot" | "switching" | null } = {},
) =>
  volumeFixture(options.machine ?? MACHINE_1, options.name ?? dockerVolumeName("shop-production", VOLUME_ID), {
    storage: {
      kind: "provisioned",
      mountpoint: "/var/lib/ployz/vol",
      bound_bytes: boundBytes,
      used_bytes: usedBytes,
      role: options.role ?? "writer",
    },
  });

const customDomain = (hostname: string, status: DomainRow["status"], reason: string | null = null, action: DomainRow["action"] = null): DomainRow => ({
  kind: "custom",
  hostname,
  service: "web",
  port: 80,
  status,
  reason,
  action,
});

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

  it("resolves server-offline alerts when a server is removed or the cluster is forgotten", async () => {
    await harness.db.insert(organizationPairing).values({
      organizationId: ORG_ID,
      encryptedPairingSecret: ENCRYPTION.encrypt(PAIRING_SECRET),
      founderClaimMachineId: MACHINE_1,
      founderMachineId: MACHINE_1,
    });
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
      machines: [
        machineRowFixture({ machine: machineFixture(MACHINE_1, "fra-1"), membership: "down" }),
        machineRowFixture({ machine: machineFixture(MACHINE_2, "fra-2"), membership: "down" }),
      ],
      incomplete: [],
    }));

    await run(dropRemovedServer({ organizationId: ORG_ID, machineId: MACHINE_2, generation: CLUSTER_KEY, removal: "removed" }));
    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active.map((item) => item.title)).toEqual(["fra-1 is offline"]);

    await run(syncVolumeSpaceNotifications(ORG_ID, {
      volumes: [provisionedVolume(950, 1000)],
      incomplete: [],
    }));
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active.map((item) => item.kind).sort()).toEqual(["server-offline", "volume-space"]);

    await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
      const testInngest = new Inngest({ id: "pr4-forget-test" });
      vi.spyOn(testInngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest: testInngest, env: { APP_URL: "https://cloud.example.com" } });
      const provide = <A, E, R>(eff: Effect.Effect<A, E, R>) => eff.pipe(Effect.provide(services));
      const forgetOrgId = "00000000-0000-4000-8000-00000000e901";
      const ownerId = yield* provide(seedStoreOrganization(forgetOrgId, { name: "ForgetOrg", slug: "forget-org" }));
      yield* provide(cloudStore);
      yield* provide(enrollStoreServer(forgetOrgId));
      const [machineRow] = yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        return yield* drizzle.select().from(organizationMachine).where(eq(organizationMachine.organizationId, forgetOrgId));
      }));
      if (machineRow === undefined) throw new Error("expected enrolled machine");
      yield* provide(syncServerOfflineNotifications(forgetOrgId, {
        machines: [machineRowFixture({ machine: machineFixture(machineRow.machineId, "fra-1"), membership: "down" })],
        incomplete: [],
      }, { generation: machineRow.clusterKey }));
      yield* provide(syncVolumeSpaceNotifications(forgetOrgId, {
        volumes: [provisionedVolume(950, 1000, { machine: machineRow.machineId })],
        incomplete: [],
      }, { generation: machineRow.clusterKey }));
      const seen = yield* provide(seeCluster(forgetOrgId));
      const forgotten = yield* provide(forgetCluster(forgetOrgId, seen.seen, Effect.succeed<string[]>([])));
      expect(forgotten.kind).toBe("forgotten");
      const after = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "forget-org" }));
      expect(after.active).toHaveLength(0);
      expect(after.resolved.map((item) => item.kind).sort()).toEqual(["server-offline", "volume-space"]);

      yield* provide(syncServerOfflineNotifications(forgetOrgId, {
        machines: [machineRowFixture({ machine: machineFixture(machineRow.machineId, "fra-1"), membership: "down" })],
        incomplete: [],
      }, { generation: machineRow.clusterKey }));
      yield* provide(syncVolumeSpaceNotifications(forgetOrgId, {
        volumes: [provisionedVolume(950, 1000, { machine: machineRow.machineId })],
        incomplete: [],
      }, { generation: machineRow.clusterKey }));
      const afterStale = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "forget-org" }));
      expect(afterStale.active).toHaveLength(0);
    })));
  }, 60_000);
});

describe("domain-attention producer", () => {
  it("opens on needs_attention including deployed ingress outages, deduplicates, and auto-resolves on ready", async () => {
    const t1 = new Date("2026-10-15T11:00:00Z");
    const t2 = new Date("2026-10-15T11:05:00Z");
    const t3 = new Date("2026-10-15T11:10:00Z");

    const first = await run(syncServiceDomainNotifications(ORG_ID, envSummary, [
      customDomain("acme.com", "needs_attention", "Waiting for DNS"),
      customDomain("down.acme.com", "needs_attention", "Ingress isn't running on fra-1. Deploy to bring it back.", { type: "deploy" }),
      customDomain("staged.acme.com", "setting_up", "Live after your next deploy", { type: "deploy" }),
    ], {
      resolveServiceId: () => Effect.succeed(SERVICE_ID),
      now: t1,
    }));
    expect(first).toEqual({ emitted: 2, resolved: 0 });

    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t1));
    expect(feed.active).toHaveLength(2);
    const acmeRow = feed.active.find((item) => item.title === "acme.com needs attention");
    expect(acmeRow).toMatchObject({
      kind: "domain-attention",
      severity: "warning",
      body: "shop / production · web · Waiting for DNS",
      target: {
        kind: "service",
        organizationSlug: "acme",
        project: "shop",
        environment: "production",
        serviceId: SERVICE_ID,
        tab: "settings",
      },
    });

    const dup = await run(syncServiceDomainNotifications(ORG_ID, envSummary, [
      customDomain("acme.com", "needs_attention", "Waiting for DNS"),
    ], { now: t2 }));
    expect(dup).toEqual({ emitted: 0, resolved: 0 });

    const resolved = await run(syncServiceDomainNotifications(ORG_ID, envSummary, [
      customDomain("acme.com", "ready"),
      customDomain("down.acme.com", "ready"),
    ], { now: t3 }));
    expect(resolved).toEqual({ emitted: 0, resolved: 2 });

    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t3));
    expect(feed.active).toHaveLength(0);
    expect(feed.resolved).toHaveLength(2);
  });

  it("resolves an alert whose hostname is no longer listed only when every domain of the Environment is listed", async () => {
    const t1 = new Date("2026-10-15T11:00:00Z");
    const t2 = new Date("2026-10-15T11:05:00Z");
    const otherEnv = { ...envSummary, id: randomUUID(), name: "staging" };
    const options = { resolveServiceId: () => Effect.succeed(SERVICE_ID), now: t1 };
    await run(syncServiceDomainNotifications(ORG_ID, envSummary, [customDomain("sonarr.acme.ployz.test", "needs_attention", "Waiting for DNS")], options));
    await run(syncServiceDomainNotifications(ORG_ID, otherEnv, [customDomain("staging.acme.com", "needs_attention", "Waiting for DNS")], options));

    const renamed = [customDomain("sonarr.zenploy.dev", "setting_up", "Setting up")];
    expect(await run(syncServiceDomainNotifications(ORG_ID, envSummary, renamed, { now: t2 }))).toEqual({ emitted: 0, resolved: 0 });
    expect(await run(syncServiceDomainNotifications(ORG_ID, envSummary, renamed, { now: t2, everyDomainListed: true }))).toEqual({ emitted: 0, resolved: 1 });

    const feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t2));
    expect(feed.active.map((item) => item.title)).toEqual(["staging.acme.com needs attention"]);
  });

  it("resolves domain alerts on domain removal and resolves volume alerts only once removal deploys", async () => {
    await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
      const testInngest = new Inngest({ id: "pr4-delete-test" });
      vi.spyOn(testInngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest: testInngest, env: { APP_URL: "https://cloud.example.com" } });
      const provide = <A, E, R>(eff: Effect.Effect<A, E, R>) => eff.pipe(Effect.provide(services));
      const delOrgId = "00000000-0000-4000-8000-00000000e902";
      const ownerId = yield* provide(seedStoreOrganization(delOrgId, { name: "DelOrg", slug: "del-org" }));
      yield* provide(enrollStoreServer(delOrgId));
      const write = (command: Parameters<typeof callStore>[2] & { operation: "write" }) =>
        provide(callStore(delOrgId, ownerId, command, {
          approval: "not_required",
          permissions: permissionsOf("owner"),
        }));

      const projId = randomUUID();
      const envId = randomUUID();
      const svcId = randomUUID();
      const volId = randomUUID();
      const depId = randomUUID();
      expect((yield* write({ operation: "write", command: { command: "create_project", id: projId, name: "shop", default_environment: envId } })).ok).toBe(true);
      expect((yield* write({ operation: "write", command: { command: "create_service", id: svcId, environment: { project: "shop", environment: "production" }, name: "web", image: "nginx:1.27" } })).ok).toBe(true);
      expect((yield* write({ operation: "write", command: { command: "add_domain", environment: { project: "shop", environment: "production" }, service: "web", hostname: "shop.example.com", port: 80 } })).ok).toBe(true);
      expect((yield* write({ operation: "write", command: { command: "create_volume", id: volId, environment: { project: "shop", environment: "production" }, name: "pg-data", storage: { kind: "provisioned", maximumBytes: 5_000_000_000 }, mounts: [{ service: "web", path: "/data" }] } })).ok).toBe(true);

      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`
          insert into config_namespace (organization_id, namespace, environment_id)
          values (${delOrgId}, 'shop-production', ${envId})
          on conflict do nothing
        `);
      }));

      yield* provide(syncVolumeSpaceNotifications(delOrgId, {
        volumes: [provisionedVolume(920, 1000, { name: dockerVolumeName("shop-production", volId) })],
        incomplete: [],
      }));
      let feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "del-org" }));
      expect(feed.active[0]?.target).toMatchObject({ kind: "server", organizationSlug: "del-org" });

      yield* provide(syncServiceDomainNotifications(delOrgId, { id: envId, project: "shop", name: "production" }, [
        customDomain("shop.example.com", "needs_attention", "Waiting for DNS"),
      ], { resolveServiceId: () => Effect.succeed(svcId) }));

      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "del-org" }));
      expect(feed.active.map((item) => item.kind).sort()).toEqual(["domain-attention", "volume-space"]);

      expect((yield* write({ operation: "write", command: { command: "remove_domain", environment: { project: "shop", environment: "production" }, domain: "shop.example.com" } })).ok).toBe(true);
      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "del-org" }));
      expect(feed.active.map((item) => item.kind)).toEqual(["volume-space"]);

      expect((yield* write({ operation: "write", command: { command: "admit", admit: "deploy", id: depId, environment: { project: "shop", environment: "production" }, services: [], version: null, accept_volume_loss: [], versions: yield* provide(signedVersions(delOrgId, { project: "shop", environment: "production" })) } })).ok).toBe(true);
      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`
          insert into config_applied (environment_id, node_id, organization_id, deployment_id, node_type, node)
          select d.environment_id, target->>'id', d.organization_id, d.id, target->>'type', saved.node::text
          from config_deployment d
          join config_saved s on s.environment_id = d.environment_id and s.revision = d.saved_revision
          cross join jsonb_array_elements(d.nodes::jsonb) target
          cross join lateral (
            select node from jsonb_array_elements(s.intent::jsonb->(target->>'type' || 's')) node
            where node->>(case target->>'type' when 'service' then 'id' else 'resourceId' end) = target->>'id'
          ) saved
          where d.id = ${depId}
        `);
        yield* drizzle.execute(sql`update config_deployment set status = 'applied', started = admitted, ended = admitted where id = ${depId}`);
      }));

      yield* provide(syncVolumeSpaceNotifications(delOrgId, {
        volumes: [provisionedVolume(960, 1000, { name: dockerVolumeName("shop-production", volId) })],
        incomplete: [],
      }));
      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "del-org" }));
      expect(feed.active[0]?.target).toMatchObject({
        kind: "volume",
        organizationSlug: "del-org",
        project: "shop",
        environment: "production",
        volumeId: volId,
      });

      expect((yield* write({ operation: "write", command: { command: "remove_volume", environment: { project: "shop", environment: "production" }, volume: "pg-data" } })).ok).toBe(true);
      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "del-org" }));
      expect(feed.active.map((item) => item.kind)).toEqual(["volume-space"]);

      const rmDepId = randomUUID();
      const store = yield* provide(cloudStore);
      yield* Effect.promise(() => store.write(delOrgId, {
        command: "admit",
        admit: "deploy",
        id: rmDepId,
        environment: { project: "shop", environment: "production" },
        services: [],
        version: null,
        accept_volume_loss: [],
      }, {
        repositories: [],
        servers: 1,
        volumes: { sought: [dockerVolumeName("shop-production", volId)], held: [], unanswered: [] },
        domains: { cluster_domain: null, certificates: null, ingress_addresses: [], lookups: [] },
      }));
      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`
          update config_deployment
          set status = 'applied',
              started = admitted,
              ended = admitted,
              run = jsonb_set(run::jsonb, array['nodes', ${volId}], '"removed"'::jsonb)::text
          where id = ${rmDepId}
        `);
      }));
      yield* provide(resolveCleanDeployNotifications(delOrgId, envId, rmDepId));
      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "del-org" }));
      expect(feed.active).toHaveLength(0);
      expect(feed.resolved.map((item) => item.kind).sort()).toEqual(["domain-attention", "volume-space"]);
    })));
  }, 60_000);
});

describe("volume-space producer and 90%/80% hysteresis", () => {
  it("classifies boundaries cleanly and keeps alert active at 85%/80% until usage drops below 80%", async () => {
    expect(classifySpace(899, 1000)).toBe("deadband");
    expect(classifySpace(900, 1000)).toBe("high");
    expect(classifySpace(800, 1000)).toBe("deadband");
    expect(classifySpace(799, 1000)).toBe("low");
    expect(classifySpace(100, 0)).toBe("ignore");

    const GB = 1_000_000_000;
    const bound = 10 * GB;

    expect(await run(syncVolumeSpaceNotifications(ORG_ID, {
      volumes: [provisionedVolume(8.5 * GB, bound)],
      incomplete: [],
    }))).toEqual({ emitted: 0, resolved: 0 });

    expect(await run(syncVolumeSpaceNotifications(ORG_ID, {
      volumes: [provisionedVolume(9.5 * GB, bound, { role: "slot" })],
      incomplete: [],
    }))).toEqual({ emitted: 0, resolved: 0 });

    expect(await run(syncVolumeSpaceNotifications(ORG_ID, {
      volumes: [provisionedVolume(9 * GB, bound)],
      incomplete: [],
    }))).toEqual({ emitted: 1, resolved: 0 });

    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active).toHaveLength(1);
    expect(feed.active[0]).toMatchObject({
      kind: "volume-space",
      severity: "warning",
      title: `${VOLUME_ID} is 90% full`,
      count: 1,
    });
    const alertId = feed.active[0]?.id;
    expect(sentIds()).toContain(`notification-opened-${alertId}`);

    expect(await run(syncVolumeSpaceNotifications(ORG_ID, {
      volumes: [provisionedVolume(9.6 * GB, bound)],
      incomplete: [],
    }))).toEqual({ emitted: 1, resolved: 0 });
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active).toHaveLength(1);
    expect(feed.active[0]?.id).toBe(alertId);
    expect(feed.active[0]?.severity).toBe("destructive");

    for (const used of [8.5 * GB, 8 * GB]) {
      expect(await run(syncVolumeSpaceNotifications(ORG_ID, {
        volumes: [provisionedVolume(used, bound)],
        incomplete: [],
      }))).toEqual({ emitted: 0, resolved: 0 });
      feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
      expect(feed.active).toHaveLength(1);
      expect(feed.active[0]?.id).toBe(alertId);
    }

    expect(await run(syncVolumeSpaceNotifications(ORG_ID, {
      volumes: [provisionedVolume(7.9 * GB, bound)],
      incomplete: [],
    }))).toEqual({ emitted: 0, resolved: 1 });
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active).toHaveLength(0);
    expect(feed.resolved).toHaveLength(1);
    expect(feed.resolved[0]?.id).toBe(alertId);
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
  it("performs zero write queries to notification across healthy heartbeat, runtime, domain, and volume ticks", async () => {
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
    const healthyDomains = [customDomain("acme.com", "ready")];
    const healthyVolumes = { volumes: [provisionedVolume(500, 1000)], incomplete: [] };
    const deadbandVolumes = { volumes: [provisionedVolume(850, 1000)], incomplete: [] };

    const startMs = performance.now();
    for (let i = 0; i < 20; i += 1) {
      await runWithSpy(syncServerOfflineNotifications(ORG_ID, healthyMachines, { generation: CLUSTER_KEY, now }));
      await runWithSpy(recordMachineSeen({ organizationId: ORG_ID, machineId: MACHINE_1 }));
      await runWithSpy(syncServiceDomainNotifications(ORG_ID, envSummary, healthyDomains, { now }));
      await runWithSpy(syncVolumeSpaceNotifications(ORG_ID, healthyVolumes, { generation: CLUSTER_KEY, now }));
      await runWithSpy(syncVolumeSpaceNotifications(ORG_ID, deadbandVolumes, { generation: CLUSTER_KEY, now }));
    }
    const elapsedMs = performance.now() - startMs;

    expect(notificationWrites, `unexpected notification writes on healthy ticks: ${notificationWrites.join("\n")}`).toEqual([]);
    expect(elapsedMs).toBeLessThan(10_000);
    expect(await run(sweepSilentServers(now))).toBe(0);
    expect(await harness.db.select().from(notification).where(eq(notification.organizationId, ORG_ID))).toHaveLength(0);

    await run(syncVolumeSpaceNotifications(ORG_ID, { volumes: [provisionedVolume(920, 1000)], incomplete: [] }, now));
    notificationWrites.length = 0;
    for (let i = 0; i < 10; i += 1) {
      await runWithSpy(syncVolumeSpaceNotifications(ORG_ID, deadbandVolumes, now));
    }
    expect(notificationWrites).toEqual([]);

    const rows = await harness.db.select().from(notification).where(and(eq(notification.organizationId, ORG_ID), eq(notification.status, "active")));
    expect(rows).toHaveLength(1);
    expect(rows[0]?.kind).toBe("volume-space");
  });

  it("background service-domain sweep emits on daemon cert failure, dedupes, resolves on recovery, and does zero writes when healthy", async () => {
    await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
      const testInngest = new Inngest({ id: "pr4-domain-sweep-test" });
      vi.spyOn(testInngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest: testInngest, env: { APP_URL: "https://cloud.example.com" } });

      let currentFrame: RuntimeView = runtimeViewFixture({
        machines: [machineRowFixture({ machine: machineFixture(MACHINE_1, "edge-1", { public_ip: "203.0.113.10" }) })],
        certificates: [certificateFixture("acme.com", { status: "available" })],
      });

      const runtimeOverride = Layer.succeed(OrganizationRuntime, {
        cancel: () => Effect.void,
        open: () => Effect.succeed({ status: "no_connection" as const }),
        attach: () => Effect.void,
        rows: () => Effect.sync(() => ({ kind: "rows" as const, view: currentFrame })),
      });

      const provide = <A, E, R>(eff: Effect.Effect<A, E, R>) =>
        eff.pipe(Effect.provide(runtimeOverride), Effect.provide(services));

      const sweepOrgId = "00000000-0000-4000-8000-00000000e903";
      const ownerId = yield* provide(seedStoreOrganization(sweepOrgId, { name: "SweepOrg", slug: "sweep-org" }));
      yield* provide(enrollStoreServer(sweepOrgId));

      const write = (command: Parameters<typeof callStore>[2] & { operation: "write" }) =>
        provide(callStore(sweepOrgId, ownerId, command, {
          approval: "not_required",
          permissions: permissionsOf("owner"),
        }));

      const projId = randomUUID();
      const envId = randomUUID();
      const svcId = randomUUID();
      const depId = randomUUID();

      expect((yield* write({ operation: "write", command: { command: "create_project", id: projId, name: "shop", default_environment: envId } })).ok).toBe(true);
      expect((yield* write({ operation: "write", command: { command: "create_service", id: svcId, environment: { project: "shop", environment: "production" }, name: "web", image: "nginx:1.27" } })).ok).toBe(true);
      expect((yield* write({ operation: "write", command: { command: "add_domain", environment: { project: "shop", environment: "production" }, service: "web", hostname: "acme.com", port: 80 } })).ok).toBe(true);
      expect((yield* write({ operation: "write", command: { command: "admit", admit: "deploy", id: depId, environment: { project: "shop", environment: "production" }, services: [], version: null, accept_volume_loss: [], versions: yield* provide(signedVersions(sweepOrgId, { project: "shop", environment: "production" })) } })).ok).toBe(true);

      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`
          insert into config_applied (environment_id, node_id, organization_id, deployment_id, node_type, node)
          select d.environment_id, target->>'id', d.organization_id, d.id, target->>'type', saved.node::text
          from config_deployment d
          join config_saved s on s.environment_id = d.environment_id and s.revision = d.saved_revision
          cross join jsonb_array_elements(d.nodes::jsonb) target
          cross join lateral (
            select node from jsonb_array_elements(s.intent::jsonb->(target->>'type' || 's')) node
            where node->>(case target->>'type' when 'service' then 'id' else 'resourceId' end) = target->>'id'
          ) saved
          where d.id = ${depId}
        `);
        yield* drizzle.execute(sql`update config_deployment set status = 'applied', started = admitted, ended = admitted where id = ${depId}`);
      }));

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

      const sweepWithSpy = (now: Date) =>
        Effect.scoped(sweepServiceDomainNotifications(now).pipe(Effect.provide(spyLayer))).pipe(
          Effect.provide(runtimeOverride),
          Effect.provide(services),
        );

      const t0 = new Date("2026-12-07T10:00:00Z");
      const healthyResult = yield* sweepWithSpy(t0);
      expect(healthyResult).toEqual({ environments: 1, emitted: 0, resolved: 0 });
      expect(notificationWrites).toEqual([]);

      let feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "sweep-org" }));
      expect(feed.active).toHaveLength(0);

      currentFrame = runtimeViewFixture({
        machines: [machineRowFixture({ machine: machineFixture(MACHINE_1, "edge-1", { public_ip: "203.0.113.10" }) })],
        certificates: [certificateFixture("acme.com", {
          status: "failure",
          last_error: "dns: NXDOMAIN",
          backoff: { failure_kind: "does_not_resolve", next_attempt_at: "2026-12-07T10:05:00Z", failures: 1 },
        })],
      });

      const t1 = new Date("2026-12-07T10:05:00Z");
      const failingResult = yield* provide(sweepServiceDomainNotifications(t1));
      expect(failingResult).toEqual({ environments: 1, emitted: 1, resolved: 0 });

      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "sweep-org" }));
      expect(feed.active).toHaveLength(1);
      expect(feed.active[0]).toMatchObject({
        kind: "domain-attention",
        title: "acme.com needs attention",
        body: "shop / production · web · Waiting for DNS",
        target: {
          kind: "service",
          organizationSlug: "sweep-org",
          project: "shop",
          environment: "production",
          serviceId: svcId,
          tab: "settings",
        },
      });

      notificationWrites.length = 0;
      const dedupeResult = yield* sweepWithSpy(new Date("2026-12-07T10:10:00Z"));
      expect(dedupeResult).toEqual({ environments: 1, emitted: 0, resolved: 0 });
      expect(notificationWrites).toEqual([]);

      currentFrame = runtimeViewFixture({
        machines: [machineRowFixture({ machine: machineFixture(MACHINE_1, "edge-1", { public_ip: "203.0.113.10" }) })],
        certificates: [certificateFixture("acme.com", { status: "available" })],
      });

      const recoveryResult = yield* provide(sweepServiceDomainNotifications(new Date("2026-12-07T10:15:00Z")));
      expect(recoveryResult).toEqual({ environments: 1, emitted: 0, resolved: 1 });

      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "sweep-org" }));
      expect(feed.active).toHaveLength(0);
      expect(feed.resolved).toHaveLength(1);
      expect(feed.resolved[0]?.title).toBe("acme.com needs attention");

      notificationWrites.length = 0;
      const postRecoveryResult = yield* sweepWithSpy(new Date("2026-12-07T10:20:00Z"));
      expect(postRecoveryResult).toEqual({ environments: 1, emitted: 0, resolved: 0 });
      expect(notificationWrites).toEqual([]);

      const sweptEnv = { id: envId, project: "shop", name: "production" };
      yield* provide(syncServiceDomainNotifications(sweepOrgId, sweptEnv, [customDomain("old.acme.com", "needs_attention", "Waiting for DNS")], {
        resolveServiceId: () => Effect.succeed(svcId),
        now: new Date("2026-12-07T10:25:00Z"),
      }));
      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`delete from config_applied where environment_id = ${envId}`);
      }));
      expect(yield* provide(sweepServiceDomainNotifications(new Date("2026-12-07T10:30:00Z")))).toEqual({ environments: 1, emitted: 0, resolved: 1 });
      expect(yield* provide(sweepServiceDomainNotifications(new Date("2026-12-07T10:35:00Z")))).toEqual({ environments: 0, emitted: 0, resolved: 0 });
    })));
  });
});
