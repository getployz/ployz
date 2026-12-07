import { randomUUID } from "node:crypto";
import type { DomainRow, EnvironmentSummary } from "@ployz/sdk";
import { and, eq } from "drizzle-orm";
import { ConfigProvider, Effect, Layer } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { callStore } from "#/modules/config-store/config-store.server";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { organizationClusterDomain } from "#/modules/cluster-domain/tables";
import {
  syncClusterDomainNotification,
  syncServiceDomainNotifications,
} from "#/modules/cluster-domain/domain-attention-notifications.server";
import { recordClusterDomainCheck } from "#/modules/cluster-domain/sync.server";
import { InngestClient } from "#/modules/inngest/client";
import { user } from "#/modules/identity/tables";
import { hashEnrollmentToken } from "#/modules/machines/enrollment.server";
import { dropRemovedServer } from "#/modules/machines/pairing-release.server";
import { forgetCluster, seeCluster } from "#/modules/machines/pairing-removal.server";
import {
  SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS,
  sweepSilentServers,
  syncServerOfflineNotifications,
} from "#/modules/machines/server-offline-notifications.server";
import { organizationMachine } from "#/modules/machines/tables";
import { listInboxNotifications } from "#/modules/notifications/notifications.server";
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
import {
  machineFixture,
  machineRowFixture,
  volumeFixture,
} from "#/modules/runtime/runtime-rows.test-fixture";
import { organizationPairing } from "#/modules/runtime/tables";
import {
  classifyVolumeSpace,
  syncVolumeSpaceNotifications,
} from "#/modules/volumes/volume-space-notifications.server";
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
const ENCRYPTION = makeSecretEncryption("pr4-notifications-test-secret");
const PAIRING_SECRET = "ppair_pr4_test_secret";
const CLUSTER_KEY = hashEnrollmentToken(PAIRING_SECRET);

let harness: PostgresTestHarness;
let adaId: string;

const inngest = new Inngest({ id: "pr4-notifications-postgres-test" });
vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });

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
  it("persists In-app and Email preferences and email unsubscribe for all three new notification types", async () => {
    const types = ["server-offline", "domain-attention", "volume-space"] as const;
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
  it("opens, deduplicates, ignores incomplete rows, and auto-resolves on runtime reconnect", async () => {
    const t1 = new Date("2026-10-15T10:00:00Z");
    const t2 = new Date("2026-10-15T10:01:00Z");
    const t3 = new Date("2026-10-15T10:02:00Z");
    const fra1 = machineFixture(MACHINE_1, "fra-1");
    const fra2 = machineFixture(MACHINE_2, "fra-2");

    // Incomplete machine rows do not emit false offline alerts.
    await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [machineRowFixture({ machine: fra2, membership: "down" })],
      incomplete: [{ kind: "machine", key: MACHINE_2 }],
    }, t1));
    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t1));
    expect(feed.active).toHaveLength(0);

    // Offline server opens one destructive alert linking to the server page.
    const first = await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [
        machineRowFixture({ machine: fra1, membership: "up", heard: "answered" }),
        machineRowFixture({ machine: fra2, membership: "down", heard: "answered" }),
      ],
      incomplete: [],
    }, t1));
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
    const firstId = feed.active[0]?.id;

    // Repeated offline tick is deduplicated with zero duplicate rows and unchanged count.
    const repeat = await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [
        machineRowFixture({ machine: fra1, membership: "up", heard: "answered" }),
        machineRowFixture({ machine: fra2, membership: "down", heard: "answered" }),
      ],
      incomplete: [],
    }, t2));
    expect(repeat).toEqual({ emitted: 0, resolved: 0 });

    // Reconnecting auto-resolves the active alert.
    const recovered = await run(syncServerOfflineNotifications(ORG_ID, {
      machines: [
        machineRowFixture({ machine: fra1, membership: "up", heard: "answered" }),
        machineRowFixture({ machine: fra2, membership: "up", heard: "answered" }),
      ],
      incomplete: [],
    }, t3));
    expect(recovered).toEqual({ emitted: 0, resolved: 1 });

    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t3));
    expect(feed.active).toHaveLength(0);
    expect(feed.resolved).toHaveLength(1);
    expect(feed.resolved[0]?.id).toBe(firstId);
  });

  it("opens on missed heartbeats past threshold and auto-resolves on OTLP heartbeat reconnect", async () => {
    const t0 = new Date("2026-10-15T10:00:00Z");
    const tSilent = new Date(t0.getTime() + SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS + 60_000);

    await harness.db.insert(organizationMachine).values({
      organizationId: ORG_ID,
      machineId: MACHINE_1,
      clusterKey: CLUSTER_KEY,
      encryptedCapability: ENCRYPTION.encrypt("cap-1"),
      machineName: "fra-1",
      observeSeenAt: t0,
    });

    // Before threshold: zero alerts emitted.
    expect(await run(sweepSilentServers(new Date(t0.getTime() + 60_000)))).toBe(0);

    // Past threshold: emits once and dedupes on repeated sweeps.
    expect(await run(sweepSilentServers(tSilent))).toBe(1);
    expect(await run(sweepSilentServers(new Date(tSilent.getTime() + 60_000)))).toBe(0);

    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, tSilent));
    expect(feed.active).toHaveLength(1);
    expect(feed.active[0]).toMatchObject({ kind: "server-offline", title: "fra-1 is offline" });

    // Heartbeat arrives via OTLP ingest -> auto-resolves.
    await run(recordMachineSeen({ organizationId: ORG_ID, machineId: MACHINE_1 }));
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active).toHaveLength(0);
    expect(feed.resolved).toHaveLength(1);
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

    // Removing fra-2 resolves only fra-2's alert.
    await run(dropRemovedServer({ organizationId: ORG_ID, machineId: MACHINE_2, generation: CLUSTER_KEY, removal: "removed" }));
    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active.map((item) => item.title)).toEqual(["fra-1 is offline"]);

    // Forgetting the cluster resolves remaining server (and volume) alerts.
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
      }));
      yield* provide(syncVolumeSpaceNotifications(forgetOrgId, {
        volumes: [provisionedVolume(950, 1000, { machine: machineRow.machineId })],
        incomplete: [],
      }));
      const seen = yield* provide(seeCluster(forgetOrgId));
      const forgotten = yield* provide(forgetCluster(forgetOrgId, seen.seen));
      expect(forgotten.kind).toBe("forgotten");
      const after = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "forget-org" }));
      expect(after.active).toHaveLength(0);
      expect(after.resolved.map((item) => item.kind).sort()).toEqual(["server-offline", "volume-space"]);
    })));
  }, 60_000);
});

describe("domain-attention producer", () => {
  it("opens on needs_attention, deduplicates, skips undeployed action, and auto-resolves on ready", async () => {
    const t1 = new Date("2026-10-15T11:00:00Z");
    const t2 = new Date("2026-10-15T11:05:00Z");
    const t3 = new Date("2026-10-15T11:10:00Z");

    const first = await run(syncServiceDomainNotifications(ORG_ID, envSummary, [
      customDomain("acme.com", "needs_attention", "Waiting for DNS"),
      customDomain("staged.acme.com", "needs_attention", "Live after your next deploy", { type: "deploy" }),
    ], {
      resolveServiceId: () => Effect.succeed(SERVICE_ID),
      now: t1,
    }));
    expect(first).toEqual({ emitted: 1, resolved: 0 });

    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t1));
    expect(feed.active).toHaveLength(1);
    expect(feed.active[0]).toMatchObject({
      kind: "domain-attention",
      severity: "warning",
      title: "acme.com needs attention",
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

    // Duplicate tick with same reason does not rewrite.
    const dup = await run(syncServiceDomainNotifications(ORG_ID, envSummary, [
      customDomain("acme.com", "needs_attention", "Waiting for DNS"),
    ], { now: t2 }));
    expect(dup).toEqual({ emitted: 0, resolved: 0 });

    // Transition to ready resolves it.
    const resolved = await run(syncServiceDomainNotifications(ORG_ID, envSummary, [
      customDomain("acme.com", "ready"),
    ], { now: t3 }));
    expect(resolved).toEqual({ emitted: 0, resolved: 1 });

    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }, t3));
    expect(feed.active).toHaveLength(0);
    expect(feed.resolved).toHaveLength(1);
  });

  it("opens and auto-resolves cluster domain alerts via recordClusterDomainCheck", async () => {
    const now = new Date();
    const validUntil = new Date(now.getTime() + 60 * 86_400_000);
    await harness.db.insert(organizationClusterDomain).values({
      organizationId: ORG_ID,
      name: "acme.ployz.test",
      endpoint: "https://dns.test",
      encryptedToken: ENCRYPTION.encrypt("dns-token"),
      reservedAt: now,
      leaseRenewedAt: now,
      recordsSyncedAt: now,
      encryptedCertificatePrivateKey: ENCRYPTION.encrypt("test-key"),
      certificateChain: "test-chain",
      certificateNotAfter: validUntil,
    });

    await run(recordClusterDomainCheck(ORG_ID, {
      kind: "probed",
      reachable: [],
      unreachable: [{ machineId: MACHINE_1, address: "203.0.113.10" }],
      taken: [],
      down: [],
      unchecked: [],
      offline: [],
    }));
    let feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active).toHaveLength(1);
    expect(feed.active[0]).toMatchObject({
      kind: "domain-attention",
      title: "acme.ployz.test needs attention",
      target: { kind: "server", organizationSlug: "acme" },
    });

    await run(recordClusterDomainCheck(ORG_ID, {
      kind: "probed",
      reachable: [{ machineId: MACHINE_1, address: "203.0.113.10" }],
      unreachable: [],
      taken: [],
      down: [],
      unchecked: [],
      offline: [],
    }));
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active).toHaveLength(0);
    expect(feed.resolved).toHaveLength(1);
  });

  it("resolves domain-attention and volume-space notifications when a domain or volume is deleted via Config Store", async () => {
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
      expect((yield* write({ operation: "write", command: { command: "create_project", id: projId, name: "shop", default_environment: envId } })).ok).toBe(true);
      expect((yield* write({ operation: "write", command: { command: "create_service", id: svcId, environment: { project: "shop", environment: "production" }, name: "web", image: "nginx:1.27" } })).ok).toBe(true);
      expect((yield* write({ operation: "write", command: { command: "add_domain", environment: { project: "shop", environment: "production" }, service: "web", hostname: "shop.example.com", port: 80 } })).ok).toBe(true);
      expect((yield* write({ operation: "write", command: { command: "create_volume", id: volId, environment: { project: "shop", environment: "production" }, name: "pg-data", storage: { kind: "provisioned", maximumBytes: 5_000_000_000 }, mounts: [{ service: "web", path: "/data" }] } })).ok).toBe(true);

      // Emit active alerts for both the custom domain and the volume.
      yield* provide(syncServiceDomainNotifications(delOrgId, { id: envId, project: "shop", name: "production" }, [
        customDomain("shop.example.com", "needs_attention", "Waiting for DNS"),
      ], { resolveServiceId: () => Effect.succeed(svcId) }));
      yield* provide(syncVolumeSpaceNotifications(delOrgId, {
        volumes: [provisionedVolume(920, 1000, { name: dockerVolumeName("shop-production", volId) })],
        incomplete: [],
      }));

      let feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "del-org" }));
      expect(feed.active.map((item) => item.kind).sort()).toEqual(["domain-attention", "volume-space"]);

      // Deleting the domain resolves domain-attention.
      expect((yield* write({ operation: "write", command: { command: "remove_domain", environment: { project: "shop", environment: "production" }, domain: "shop.example.com" } })).ok).toBe(true);
      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "del-org" }));
      expect(feed.active.map((item) => item.kind)).toEqual(["volume-space"]);

      // Deleting the volume resolves volume-space.
      expect((yield* write({ operation: "write", command: { command: "remove_volume", environment: { project: "shop", environment: "production" }, volume: "pg-data" } })).ok).toBe(true);
      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "del-org" }));
      expect(feed.active).toHaveLength(0);
      expect(feed.resolved.map((item) => item.kind).sort()).toEqual(["domain-attention", "volume-space"]);
    })));
  }, 60_000);
});

describe("volume-space producer and 90%/80% hysteresis", () => {
  it("classifies boundaries cleanly and keeps alert active at 85%/80% until usage drops below 80%", async () => {
    expect(classifyVolumeSpace(899, 1000)).toBe("deadband");
    expect(classifyVolumeSpace(900, 1000)).toBe("high");
    expect(classifyVolumeSpace(800, 1000)).toBe("deadband");
    expect(classifyVolumeSpace(799, 1000)).toBe("low");
    expect(classifyVolumeSpace(100, 0)).toBe("ignore");

    const GB = 1_000_000_000;
    const bound = 10 * GB;

    // 85% with no prior alert stays silent.
    expect(await run(syncVolumeSpaceNotifications(ORG_ID, {
      volumes: [provisionedVolume(8.5 * GB, bound)],
      incomplete: [],
    }))).toEqual({ emitted: 0, resolved: 0 });

    // Mirror slot copies at 95% do not emit duplicate alerts.
    expect(await run(syncVolumeSpaceNotifications(ORG_ID, {
      volumes: [provisionedVolume(9.5 * GB, bound, { role: "slot" })],
      incomplete: [],
    }))).toEqual({ emitted: 0, resolved: 0 });

    // Crossing 90% opens a warning alert.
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

    // Crossing 95% escalates severity to destructive in place (same alert row).
    expect(await run(syncVolumeSpaceNotifications(ORG_ID, {
      volumes: [provisionedVolume(9.6 * GB, bound)],
      incomplete: [],
    }))).toEqual({ emitted: 1, resolved: 0 });
    feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active).toHaveLength(1);
    expect(feed.active[0]?.id).toBe(alertId);
    expect(feed.active[0]?.severity).toBe("destructive");

    // Dropping to 85% and 80% keeps the alert ACTIVE (hysteresis deadband).
    for (const used of [8.5 * GB, 8 * GB]) {
      expect(await run(syncVolumeSpaceNotifications(ORG_ID, {
        volumes: [provisionedVolume(used, bound)],
        incomplete: [],
      }))).toEqual({ emitted: 0, resolved: 0 });
      feed = await run(listInboxNotifications({ userId: adaId }, { scope: "organization", organizationSlug: "acme" }));
      expect(feed.active).toHaveLength(1);
      expect(feed.active[0]?.id).toBe(alertId);
    }

    // Dropping to 79% resolves the alert.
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
    const clusterRow = {
      name: "acme.ployz.test",
      recordsSyncedAt: now,
      traffic: {
        kind: "probed" as const,
        reachable: [{ machineId: MACHINE_1, address: "203.0.113.10" }],
        unreachable: [],
        taken: [],
        down: [],
        unchecked: [],
        offline: [],
      },
      certificateNotAfter: new Date(now.getTime() + 60 * 86_400_000),
    };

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
      await runWithSpy(syncServerOfflineNotifications(ORG_ID, healthyMachines, now));
      await runWithSpy(recordMachineSeen({ organizationId: ORG_ID, machineId: MACHINE_1 }));
      await runWithSpy(syncServiceDomainNotifications(ORG_ID, envSummary, healthyDomains, { now }));
      await runWithSpy(syncClusterDomainNotification(ORG_ID, clusterRow, now));
      await runWithSpy(syncVolumeSpaceNotifications(ORG_ID, healthyVolumes, now));
      await runWithSpy(syncVolumeSpaceNotifications(ORG_ID, deadbandVolumes, now));
    }
    await runWithSpy(sweepSilentServers(now));
    const elapsedMs = performance.now() - startMs;

    expect(notificationWrites, `unexpected notification writes on healthy ticks: ${notificationWrites.join("\n")}`).toEqual([]);
    expect(elapsedMs).toBeLessThan(10_000);

    // Also verify zero writes in the hysteresis deadband when an alert is already active.
    await run(syncVolumeSpaceNotifications(ORG_ID, { volumes: [provisionedVolume(920, 1000)], incomplete: [] }, now));
    notificationWrites.length = 0;
    for (let i = 0; i < 10; i += 1) {
      await runWithSpy(syncVolumeSpaceNotifications(ORG_ID, deadbandVolumes, now));
    }
    expect(notificationWrites).toEqual([]);

    // Confirm zero rows mutated when healthy ticks ran.
    const rows = await harness.db.select().from(notification).where(and(eq(notification.organizationId, ORG_ID), eq(notification.status, "active")));
    expect(rows).toHaveLength(1);
    expect(rows[0]?.kind).toBe("volume-space");
  });
});
