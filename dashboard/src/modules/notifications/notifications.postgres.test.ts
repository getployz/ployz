import { randomUUID } from "node:crypto";
import { eq, sql } from "drizzle-orm";
import { ConfigProvider, Effect, Layer } from "effect";
import { Inngest } from "inngest";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { InngestClient } from "#/modules/inngest/client";
import { user } from "#/modules/identity/tables";
import { member, organization } from "#/modules/organization/tables";
import {
  buildInboxQuery,
  buildInboxUnreadSummaryQuery,
  emitNotification,
  listInboxNotifications,
  manualResolveNotification,
  markAllRead,
  markRead,
  resolveByResource,
  resolveByResourceKind,
  resolveNotification,
  resolveNotificationsByPrefix,
  sweepExpiredNotifications,
} from "#/modules/notifications/notifications.server";
import {
  getNotificationSettings,
  setNotificationChannel,
  setNotificationInApp,
  unsubscribe,
} from "#/modules/notifications/preferences.server";
import { notification, notificationPreference, notificationReceipt } from "#/modules/notifications/tables";
import { NOTIFICATION_TYPE_IDS, type NotificationType } from "#/modules/notifications/notification-types";
import { machineUpgradeAttemptId } from "#/modules/runtime/ployz.server";
import { finishUpgradeAttempt, recordUpgradeAttempt } from "#/modules/server-upgrade/server-upgrade.server";
import { sendUptimeAlerts } from "#/modules/uptime/alert-mail.server";
import { controlPlaneStatements } from "#/modules/uptime/incident-fence.test-fixture";
import { claimCrashMail } from "#/modules/observe-ingest/crash-mail.server";
import { crashEvent } from "#/modules/observe-ingest/tables";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { notifyGithubDeployTrouble, resolveCleanDeployNotifications } from "#/modules/config-store/deploy-failed-mail.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { testConfigEnvironment } from "#/test/config-environment";
import { machineId } from "#/test/ids";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";
import { enrollStoreServer, seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const ORG_A = "00000000-0000-4000-8000-00000000c101";
const ORG_B = "00000000-0000-4000-8000-00000000c102";
const SERVICE_1 = "00000000-0000-4000-8000-00000000c201";
const SERVICE_2 = "00000000-0000-4000-8000-00000000c202";
const MACHINE_1 = machineId("1");

let harness: PostgresTestHarness;
let ada: string;
let bob: string;
let outsider: string;

const inngest = new Inngest({ id: "notifications-postgres-test" });
vi.spyOn(inngest, "send").mockResolvedValue({ ids: [] });

const run = <A, E>(effect: Effect.Effect<A, E, Database | AppConfig | InngestClient>) => {
  const config = AppConfig.layer.pipe(Layer.provide(ConfigProvider.layer(ConfigProvider.fromEnv({
    env: { ...testConfigEnvironment(), APP_URL: "https://cloud.example.com", DATABASE_URL: harness.databaseUrl },
  }))));
  return harness.runEffect(effect.pipe(Effect.provide(config), Effect.provideService(InngestClient, inngest)));
};

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  const users = await harness.db.insert(user).values([
    { email: "ada@notifs.test", name: "Ada Lovelace" },
    { email: "bob@notifs.test", name: "Bob Builder" },
    { email: "out@notifs.test", name: "Outsider" },
  ]).returning({ id: user.id });
  [ada, bob, outsider] = users.map((row) => row.id) as [string, string, string];
  await harness.db.insert(organization).values([
    { id: ORG_A, name: "Acme", slug: "acme" },
    { id: ORG_B, name: "Globex", slug: "globex" },
  ]);
  await harness.db.insert(member).values([
    { userId: ada, organizationId: ORG_A, role: "owner" },
    { userId: ada, organizationId: ORG_B, role: "member" },
    { userId: bob, organizationId: ORG_A, role: "member" },
    { userId: outsider, organizationId: ORG_B, role: "owner" },
  ]);
}, 60_000);

afterAll(async () => {
  await harness?.stop();
});

beforeEach(async () => {
  await harness.db.delete(notificationReceipt);
  await harness.db.delete(notification);
  await harness.db.delete(notificationPreference);
});

describe("notification store core operations", () => {
  it("deduplicates active notifications by (organizationId, dedupeKey) and starts fresh after resolution", async () => {
    const t1 = new Date("2026-10-15T10:00:00Z");
    const t2 = new Date("2026-10-15T10:05:00Z");
    const t3 = new Date("2026-10-15T10:10:00Z");

    const first = await run(emitNotification({
      organizationId: ORG_A,
      kind: "crash",
      dedupeKey: `crash:${SERVICE_1}`,
      severity: "destructive",
      title: "web crashed",
      body: "shop / production · exit 1",
      target: { kind: "service", organizationSlug: "acme", project: "shop", environment: "production", serviceId: SERVICE_1, tab: "logs" },
      resourceKind: "service",
      resourceId: SERVICE_1,
      now: t1,
    }));
    const second = await run(emitNotification({
      organizationId: ORG_A,
      kind: "crash",
      dedupeKey: `crash:${SERVICE_1}`,
      severity: "destructive",
      title: "web crashed 2 times",
      body: "shop / production · OOM",
      target: { kind: "service", organizationSlug: "acme", project: "shop", environment: "production", serviceId: SERVICE_1, tab: "logs" },
      resourceKind: "service",
      resourceId: SERVICE_1,
      now: t2,
    }));

    expect(second.id).toBe(first.id);
    expect(second.count).toBe(2);

    const resolved = await run(resolveNotification(ORG_A, `crash:${SERVICE_1}`, t2));
    expect(resolved).toBe(1);
    expect(await run(resolveNotification(ORG_A, `crash:${SERVICE_1}`, t2))).toBe(0);

    const third = await run(emitNotification({
      organizationId: ORG_A,
      kind: "crash",
      dedupeKey: `crash:${SERVICE_1}`,
      severity: "destructive",
      title: "web crashed again",
      body: "shop / production · exit 137",
      target: null,
      resourceKind: "service",
      resourceId: SERVICE_1,
      now: t3,
    }));

    expect(third.id).not.toBe(first.id);
    expect(third.count).toBe(1);
  });

  it("handles auto_resolve_at quiet-window expiry at query time, during emit, and via sweep", async () => {
    const start = new Date("2026-10-15T10:00:00Z");
    const expiresAt = new Date("2026-10-15T11:00:00Z");
    const beforeExpiry = new Date("2026-10-15T10:30:00Z");
    const afterExpiry = new Date("2026-10-15T11:05:00Z");

    const first = await run(emitNotification({
      organizationId: ORG_A,
      kind: "crash",
      dedupeKey: `crash:${SERVICE_1}`,
      severity: "destructive",
      title: "web crashed",
      body: "exit 1",
      target: null,
      resourceKind: "service",
      resourceId: SERVICE_1,
      autoResolveAt: expiresAt,
      now: start,
    }));

    const feedBefore = await run(listInboxNotifications({ userId: ada }, { scope: "organization", organizationSlug: "acme" }, beforeExpiry));
    expect(feedBefore.active).toHaveLength(1);
    expect(feedBefore.resolved).toHaveLength(0);
    expect(feedBefore.unreadActiveCount).toBe(1);

    const feedAfter = await run(listInboxNotifications({ userId: ada }, { scope: "organization", organizationSlug: "acme" }, afterExpiry));
    expect(feedAfter.active).toHaveLength(0);
    expect(feedAfter.resolved).toHaveLength(1);
    expect(feedAfter.resolved[0]?.status).toBe("resolved");
    expect(feedAfter.resolved[0]?.resolvedAt).toBe(expiresAt.toISOString());
    expect(feedAfter.unreadActiveCount).toBe(0);

    const fresh = await run(emitNotification({
      organizationId: ORG_A,
      kind: "crash",
      dedupeKey: `crash:${SERVICE_1}`,
      severity: "destructive",
      title: "web crashed fresh",
      body: "exit 1",
      target: null,
      resourceKind: "service",
      resourceId: SERVICE_1,
      autoResolveAt: new Date("2026-10-15T12:05:00Z"),
      now: afterExpiry,
    }));
    expect(fresh.id).not.toBe(first.id);
    expect(fresh.count).toBe(1);

    expect(await run(sweepExpiredNotifications(new Date("2026-10-15T12:06:00Z")))).toBe(1);
    expect(await run(sweepExpiredNotifications(new Date("2026-10-15T12:07:00Z")))).toBe(0);
  });

  it("resolves active notifications by resource and resource kind on deletion", async () => {
    await run(emitNotification({
      organizationId: ORG_A,
      kind: "uptime",
      dedupeKey: "uptime:inc-1",
      severity: "destructive",
      title: "api is down",
      body: "502",
      target: null,
      resourceKind: "service",
      resourceId: SERVICE_1,
    }));
    await run(emitNotification({
      organizationId: ORG_A,
      kind: "crash",
      dedupeKey: `crash:${SERVICE_1}`,
      severity: "destructive",
      title: "api crashed",
      body: "OOM",
      target: null,
      resourceKind: "service",
      resourceId: SERVICE_1,
    }));
    await run(emitNotification({
      organizationId: ORG_A,
      kind: "upgrade-failed",
      dedupeKey: `upgrade-failed:${MACHINE_1}`,
      severity: "destructive",
      title: "fra-1 didn't upgrade",
      body: "Rolled back",
      target: null,
      resourceKind: "server",
      resourceId: MACHINE_1,
    }));

    expect(await run(resolveByResource(ORG_A, "service", SERVICE_1))).toBe(2);
    const afterServiceDelete = await run(listInboxNotifications({ userId: ada }, { scope: "organization", organizationSlug: "acme" }));
    expect(afterServiceDelete.active.map((n) => n.kind)).toEqual(["upgrade-failed"]);
    expect(afterServiceDelete.resolved).toHaveLength(2);

    expect(await run(resolveByResourceKind(ORG_A, "server"))).toBe(1);
    const afterClusterForget = await run(listInboxNotifications({ userId: ada }, { scope: "organization", organizationSlug: "acme" }));
    expect(afterClusterForget.active).toHaveLength(0);
  });

  it("records resolved_by_user_id on manual resolve and rejects non-members", async () => {
    const emitted = await run(emitNotification({
      organizationId: ORG_A,
      kind: "deploy-failed",
      dedupeKey: `deploy-failed:${SERVICE_1}`,
      severity: "warning",
      title: "web is waiting to deploy",
      body: "shop / production · waiting",
      target: null,
    }));

    await expect(run(manualResolveNotification({ userId: outsider }, emitted.id))).rejects.toThrow("Notification not found.");

    await run(manualResolveNotification({ userId: bob }, emitted.id));
    const [row] = await harness.db.select().from(notification).where(eq(notification.id, emitted.id));
    expect(row?.status).toBe("resolved");
    expect(row?.resolvedByUserId).toBe(bob);

    const feed = await run(listInboxNotifications({ userId: ada }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active).toHaveLength(0);
    expect(feed.resolved[0]?.resolvedByName).toBe("Bob Builder");
  });

  it("isolates per-user read receipts and respects Organization vs All scopes", async () => {
    const nA = await run(emitNotification({
      organizationId: ORG_A,
      kind: "uptime",
      dedupeKey: "uptime:a1",
      severity: "destructive",
      title: "acme down",
      body: "502",
      target: null,
    }));
    const nB = await run(emitNotification({
      organizationId: ORG_B,
      kind: "deploy-failed",
      dedupeKey: "deploy-failed:b1",
      severity: "warning",
      title: "globex deploy waiting",
      body: "waiting",
      target: null,
    }));

    const adaAcme = await run(listInboxNotifications({ userId: ada }, { scope: "organization", organizationSlug: "acme" }));
    expect(adaAcme.active.map((n) => n.id)).toEqual([nA.id]);
    expect(adaAcme.unreadActiveCount).toBe(1);
    expect(adaAcme.highestUnreadSeverity).toBe("destructive");

    const adaAll = await run(listInboxNotifications({ userId: ada }, { scope: "all" }));
    expect(adaAll.active).toHaveLength(2);
    expect(adaAll.unreadActiveCount).toBe(2);
    expect(adaAll.highestUnreadSeverity).toBe("destructive");

    await run(markRead({ userId: ada }, nA.id));
    await expect(run(markRead({ userId: outsider }, nA.id))).rejects.toThrow("Notification not found.");

    const adaAllAfterRead = await run(listInboxNotifications({ userId: ada }, { scope: "all" }));
    expect(adaAllAfterRead.unreadActiveCount).toBe(1);
    expect(adaAllAfterRead.highestUnreadSeverity).toBe("warning");
    expect(adaAllAfterRead.active.find((n) => n.id === nA.id)?.isRead).toBe(true);
    expect(adaAllAfterRead.active.find((n) => n.id === nB.id)?.isRead).toBe(false);

    const bobAcme = await run(listInboxNotifications({ userId: bob }, { scope: "organization", organizationSlug: "acme" }));
    expect(bobAcme.unreadActiveCount).toBe(1);
    expect(bobAcme.active[0]?.isRead).toBe(false);

    const nA2 = await run(emitNotification({
      organizationId: ORG_A,
      kind: "crash",
      dedupeKey: "crash:a2",
      severity: "warning",
      title: "acme worker crashed",
      body: "exit 1",
      target: null,
    }));
    await run(markAllRead({ userId: ada }, { scope: "organization", organizationSlug: "acme" }));
    const adaAcmeAfterOrgRead = await run(listInboxNotifications({ userId: ada }, { scope: "organization", organizationSlug: "acme" }));
    expect(adaAcmeAfterOrgRead.unreadActiveCount).toBe(0);
    expect(adaAcmeAfterOrgRead.active.find((n) => n.id === nA2.id)?.isRead).toBe(true);
    const adaAllAfterOrgRead = await run(listInboxNotifications({ userId: ada }, { scope: "all" }));
    expect(adaAllAfterOrgRead.unreadActiveCount).toBe(1);
    expect(adaAllAfterOrgRead.active.find((n) => n.id === nB.id)?.isRead).toBe(false);

    await run(markAllRead({ userId: ada }, { scope: "all" }));
    const adaAllDone = await run(listInboxNotifications({ userId: ada }, { scope: "all" }));
    expect(adaAllDone.unreadActiveCount).toBe(0);
    expect(adaAllDone.highestUnreadSeverity).toBeNull();
  });

  it("filters in_app = false per user and keeps in_app enabled after email unsubscribe", async () => {
    await run(emitNotification({
      organizationId: ORG_A,
      kind: "uptime",
      dedupeKey: "uptime:1",
      severity: "destructive",
      title: "api down",
      body: "502",
      target: null,
    }));
    await run(emitNotification({
      organizationId: ORG_A,
      kind: "crash",
      dedupeKey: `crash:${SERVICE_2}`,
      severity: "destructive",
      title: "worker crashed",
      body: "OOM",
      target: null,
    }));

    await run(setNotificationInApp(ada, "crash", false));
    await run(unsubscribe({ userId: ada, type: "uptime" }));

    const settings = await run(getNotificationSettings({ userId: ada }));
    expect(settings.inApp.crash).toBe(false);
    expect(settings.inApp.uptime).toBe(true);
    expect(settings.channels.uptime).toBe("none");
    expect(settings.channels.crash).toBe("email");

    const adaFeed = await run(listInboxNotifications({ userId: ada }, { scope: "organization", organizationSlug: "acme" }));
    expect(adaFeed.active.map((n) => n.kind)).toEqual(["uptime"]);
    expect(adaFeed.unreadActiveCount).toBe(1);

    const bobFeed = await run(listInboxNotifications({ userId: bob }, { scope: "organization", organizationSlug: "acme" }));
    expect(bobFeed.active).toHaveLength(2);

    await run(setNotificationChannel(ada, "crash", "none"));
    const mutedBoth = await run(getNotificationSettings({ userId: ada }));
    expect(mutedBoth.inApp.crash).toBe(false);
    expect(mutedBoth.channels.crash).toBe("none");

    await run(setNotificationChannel(ada, "crash", "email"));
    const reenabledEmail = await run(getNotificationSettings({ userId: ada }));
    expect(reenabledEmail.inApp.crash).toBe(false);
    expect(reenabledEmail.channels.crash).toBe("email");
  });

  it("resolves upgrade-failed notifications on the next succeeded upgrade of that server", async () => {
    await run(emitNotification({
      organizationId: ORG_A,
      kind: "upgrade-failed",
      dedupeKey: `upgrade-failed:${MACHINE_1}`,
      severity: "destructive",
      title: "fra-1 didn't upgrade to 0.2.6",
      body: "Rolled back to 0.2.5.",
      target: { kind: "server", organizationSlug: "acme", machineId: MACHINE_1 },
      resourceKind: "server",
      resourceId: MACHINE_1,
    }));

    const attemptId = machineUpgradeAttemptId(randomUUID());
    await run(recordUpgradeAttempt({
      request: { organizationId: ORG_A, machineId: MACHINE_1, trigger: "manual", userId: ada },
      attemptId,
      channel: "stable",
      fromVersion: "0.2.5",
      inngestRunId: "run-upgrade-1",
      serverName: "fra-1",
    }));
    await run(finishUpgradeAttempt({
      organizationId: ORG_A,
      attemptId,
      outcome: "succeeded",
      stage: null,
      error: null,
    }));

    const feed = await run(listInboxNotifications({ userId: ada }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active).toHaveLength(0);
    expect(feed.resolved).toHaveLength(1);
    expect(feed.resolved[0]?.kind).toBe("upgrade-failed");
  });

  it("supports prefix resolution for environment deploy-failed notifications", async () => {
    const envId = "00000000-0000-4000-8000-00000000c301";
    await run(emitNotification({
      organizationId: ORG_A,
      kind: "deploy-failed",
      dedupeKey: `deploy-failed:${envId}:${SERVICE_1}`,
      severity: "destructive",
      title: "web failed",
      body: "build failed",
      target: null,
    }));
    await run(emitNotification({
      organizationId: ORG_A,
      kind: "deploy-failed",
      dedupeKey: `deploy-failed:${envId}`,
      severity: "destructive",
      title: "env deploy failed",
      body: "no servers",
      target: null,
    }));

    expect(await run(resolveNotificationsByPrefix(ORG_A, `deploy-failed:${envId}`))).toBe(2);
    const feed = await run(listInboxNotifications({ userId: ada }, { scope: "organization", organizationSlug: "acme" }));
    expect(feed.active).toHaveLength(0);
  });
});

describe("producer end-to-end integration (uptime, crash, deploy-failed)", () => {
  it("emits and auto-resolves uptime, crash, and deploy-failed notifications even when email is off", async () => {
    const prodOrg = "00000000-0000-4000-8000-00000000c401";
    const projectId = "00000000-0000-4000-8000-00000000c402";
    const envId = "00000000-0000-4000-8000-00000000c403";
    const svcId = "00000000-0000-4000-8000-00000000c404";
    const depId = "00000000-0000-4000-8000-00000000c405";
    const engineId = "e".repeat(32);

    await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
      const testInngest = new Inngest({ id: "producer-e2e-test" });
      vi.spyOn(testInngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest: testInngest, env: { APP_URL: "https://cloud.example.com" } });
      const provide = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services));

      const ownerId = yield* provide(seedStoreOrganization(prodOrg, { name: "ProdOrg", slug: "prodorg" }));
      yield* provide(enrollStoreServer(prodOrg));
      const enrolledMachine = machineId("0");
      for (const type of NOTIFICATION_TYPE_IDS) {
        yield* provide(setNotificationChannel(ownerId, type, "none"));
      }
      const store = yield* provide(cloudStore);
      yield* Effect.promise(() => store.write(prodOrg, { command: "create_project", id: projectId, name: "shop", default_environment: envId }));
      yield* Effect.promise(() => store.write(prodOrg, { command: "create_service", id: svcId, environment: { project: null, environment: null }, name: "web", image: "nginx:1" }));

      const [check] = yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        return yield* drizzle.execute<{ id: string }>(sql`
          insert into uptime_check (organization_id, name, url, environment_id, service_id)
          values (${prodOrg}, 'web', 'https://web.prodorg.test/health', ${envId}, ${svcId}) returning id
        `, "objects");
      }));
      if (check === undefined) throw new Error("expected uptime_check row");
      const runStatement = (text: string, values: readonly unknown[]) => provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        return yield* drizzle.execute(
          sql.join(text.split(/\$(\d+)/).map((part, idx) => (idx % 2 === 0 ? sql.raw(part) : sql`${values[Number(part) - 1]}`))),
          "objects",
        );
      }));
      const incidentId = randomUUID();
      const evidence = {
        quorum: { distinctRegions: 2 },
        observations: [{ region: "fra", kind: "confirm", verdict: "fail", status: 503, failedPhase: null, error: null, remoteIp: null, at: "2026-10-15T03:00:00Z" }],
      };
      yield* runStatement(controlPlaneStatements.open, [check.id, 1, incidentId, "2026-10-15T03:00:00Z", evidence, { transition: "opened" }]);
      yield* provide(sendUptimeAlerts(new Date("2026-10-15T03:01:00Z")));

      let feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "prodorg" }, new Date("2026-10-15T03:01:30Z")));
      expect(feed.active.map((n) => n.kind)).toEqual(["uptime"]);
      expect(feed.active[0]?.title).toBe("web is down");
      expect(feed.active[0]?.target).toMatchObject({ kind: "service", serviceId: svcId, tab: "monitoring" });

      yield* runStatement(controlPlaneStatements.observedClose, [incidentId, 1, "2026-10-15T03:05:00Z", { kind: "observed" }, { transition: "resolved" }]);
      yield* provide(sendUptimeAlerts(new Date("2026-10-15T03:06:00Z")));
      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "prodorg" }, new Date("2026-10-15T03:06:30Z")));
      expect(feed.active).toHaveLength(0);
      expect(feed.resolved.some((n) => n.kind === "uptime")).toBe(true);

      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`insert into config_namespace (organization_id, namespace, environment_id) values (${prodOrg}, 'shop-prod', ${envId}) on conflict do nothing`);
        yield* drizzle.insert(crashEvent).values({
          organizationId: prodOrg, machineId: enrolledMachine, eventId: "c-1", serviceId: engineId, serviceName: "shop-prod/web",
          replica: "1", containerId: "b".repeat(64), deploymentId: null, exitCode: 137, oom: true,
          occurredAt: new Date("2026-10-15T04:00:00Z"), receivedAt: new Date("2026-10-15T04:00:00Z"),
        });
      }));
      yield* Effect.promise(() => store.write(prodOrg, { command: "admit", admit: "deploy", id: depId, environment: { project: null, environment: null }, services: [], version: null, accept_volume_loss: [] }));
      yield* provide(claimCrashMail(prodOrg, engineId, new Date("2026-10-15T04:01:00Z"), new Map([[enrolledMachine, "fra-1"]])));
      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.insert(crashEvent).values({
          organizationId: prodOrg, machineId: enrolledMachine, eventId: "c-2", serviceId: engineId, serviceName: "shop-prod/web",
          replica: "1", containerId: "c".repeat(64), deploymentId: null, exitCode: 137, oom: true,
          occurredAt: new Date("2026-10-15T04:20:00Z"), receivedAt: new Date("2026-10-15T04:20:00Z"),
        });
      }));
      const waitResult = yield* provide(claimCrashMail(prodOrg, engineId, new Date("2026-10-15T04:21:00Z"), new Map([[enrolledMachine, "fra-1"]])));
      expect(waitResult.kind).toBe("wait");
      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "prodorg" }, new Date("2026-10-15T04:22:00Z")));
      expect(feed.active).toHaveLength(1);
      expect(feed.active[0]?.kind).toBe("crash");
      expect(feed.active[0]?.count).toBe(2);
      expect(feed.active[0]?.target).toMatchObject({ kind: "service", serviceId: svcId, tab: "logs" });

      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "prodorg" }, new Date("2026-10-15T05:25:00Z")));
      expect(feed.active).toHaveLength(0);

      yield* Effect.promise(() => store.runDeployment(prodOrg, depId, "runner-1", [], { failure: "build failed" }));
      yield* provide(notifyGithubDeployTrouble({ organizationId: prodOrg, environmentId: envId, deploymentId: depId, trigger: "github" }));
      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "prodorg" }, new Date("2026-10-15T05:30:00Z")));
      expect(feed.active.map((n) => n.kind)).toEqual(["deploy-failed"]);
      expect(feed.active[0]?.target).toMatchObject({ kind: "deployment", deploymentId: depId });

      const cleanDepId = "00000000-0000-4000-8000-00000000c406";
      yield* Effect.promise(() => store.write(prodOrg, { command: "admit", admit: "deploy", id: cleanDepId, environment: { project: null, environment: null }, services: [], version: null, accept_volume_loss: [] }));
      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`
          update config_deployment
          set status = 'applied', started = admitted, ended = admitted
          where id = ${cleanDepId}
        `);
      }));
      yield* provide(emitNotification({
        organizationId: prodOrg,
        kind: "crash",
        dedupeKey: `crash:${svcId}`,
        severity: "destructive",
        title: "web crashed",
        body: "shop / production · exit 1",
        target: null,
        resourceKind: "service",
        resourceId: svcId,
        now: new Date("2026-10-15T05:30:30Z"),
      }));
      yield* provide(resolveCleanDeployNotifications(prodOrg, envId, cleanDepId));
      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "prodorg" }, new Date("2026-10-15T05:31:00Z")));
      expect(feed.active.filter((n) => n.kind === "deploy-failed")).toHaveLength(0);
    })));
  }, 60_000);

  it("does not reopen a manually resolved crash notification when the delayed email retry runs", async () => {
    const prodOrg = "00000000-0000-4000-8000-00000000c501";
    const projectId = "00000000-0000-4000-8000-00000000c502";
    const envId = "00000000-0000-4000-8000-00000000c503";
    const svcId = "00000000-0000-4000-8000-00000000c504";

    await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
      const testInngest = new Inngest({ id: "crash-resolve-retry-test" });
      vi.spyOn(testInngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest: testInngest, env: { APP_URL: "https://cloud.example.com" } });
      const provide = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services));

      const ownerId = yield* provide(seedStoreOrganization(prodOrg, { name: "CrashOrg", slug: "crashorg" }));
      yield* provide(enrollStoreServer(prodOrg));
      const enrolledMachine = machineId("0");
      const store = yield* provide(cloudStore);
      yield* Effect.promise(() => store.write(prodOrg, { command: "create_project", id: projectId, name: "shop", default_environment: envId }));
      yield* Effect.promise(() => store.write(prodOrg, { command: "create_service", id: svcId, environment: { project: null, environment: null }, name: "api", image: "nginx:1" }));

      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`insert into config_namespace (organization_id, namespace, environment_id) values (${prodOrg}, 'shop-prod', ${envId}) on conflict do nothing`);
        yield* drizzle.insert(crashEvent).values({
          organizationId: prodOrg, machineId: enrolledMachine, eventId: "r-1", serviceId: svcId, serviceName: "shop-prod/api",
          replica: "1", containerId: "a".repeat(64), deploymentId: null, exitCode: 137, oom: true,
          occurredAt: new Date("2026-10-15T04:00:00Z"), receivedAt: new Date("2026-10-15T04:00:00Z"),
        });
      }));
      const firstClaim = yield* provide(claimCrashMail(prodOrg, svcId, new Date("2026-10-15T04:01:00Z"), new Map([[enrolledMachine, "fra-1"]])));
      expect(firstClaim).toEqual({ kind: "mailed", count: 1 });

      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.insert(crashEvent).values({
          organizationId: prodOrg, machineId: enrolledMachine, eventId: "r-2", serviceId: svcId, serviceName: "shop-prod/api",
          replica: "1", containerId: "b".repeat(64), deploymentId: null, exitCode: 137, oom: true,
          occurredAt: new Date("2026-10-15T04:20:00Z"), receivedAt: new Date("2026-10-15T04:20:00Z"),
        });
      }));
      const waitClaim = yield* provide(claimCrashMail(prodOrg, svcId, new Date("2026-10-15T04:21:00Z"), new Map([[enrolledMachine, "fra-1"]])));
      expect(waitClaim.kind).toBe("wait");

      const beforeResolve = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "crashorg" }, new Date("2026-10-15T04:22:00Z")));
      expect(beforeResolve.active).toHaveLength(1);
      const originalId = beforeResolve.active[0]?.id;
      if (originalId === undefined) throw new Error("expected active crash notification");

      yield* provide(manualResolveNotification({ userId: ownerId }, originalId, new Date("2026-10-15T04:25:00Z")));

      const retryClaim = yield* provide(claimCrashMail(prodOrg, svcId, new Date("2026-10-15T05:01:00Z"), new Map([[enrolledMachine, "fra-1"]])));
      expect(retryClaim).toEqual({ kind: "mailed", count: 1 });

      const afterRetry = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "crashorg" }, new Date("2026-10-15T05:02:00Z")));
      expect(afterRetry.active).toHaveLength(0);
      expect(afterRetry.resolved).toHaveLength(1);
      expect(afterRetry.resolved[0]?.id).toBe(originalId);
      expect(afterRetry.resolved[0]?.status).toBe("resolved");

      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.insert(crashEvent).values({
          organizationId: prodOrg, machineId: enrolledMachine, eventId: "r-3", serviceId: svcId, serviceName: "shop-prod/api",
          replica: "1", containerId: "c".repeat(64), deploymentId: null, exitCode: 1, oom: false,
          occurredAt: new Date("2026-10-15T05:10:00Z"), receivedAt: new Date("2026-10-15T05:10:00Z"),
        });
      }));
      yield* provide(claimCrashMail(prodOrg, svcId, new Date("2026-10-15T05:11:00Z"), new Map([[enrolledMachine, "fra-1"]])));
      const afterNewCrash = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "crashorg" }, new Date("2026-10-15T05:12:00Z")));
      expect(afterNewCrash.active).toHaveLength(1);
      expect(afterNewCrash.active[0]?.id).not.toBe(originalId);
      expect(afterNewCrash.active[0]?.count).toBe(1);
    })));
  }, 60_000);

  it("resolves an active uptime notification even when its recovery email alert expires after 1 hour", async () => {
    const prodOrg = "00000000-0000-4000-8000-00000000c601";
    const projectId = "00000000-0000-4000-8000-00000000c602";
    const envId = "00000000-0000-4000-8000-00000000c603";
    const svcId = "00000000-0000-4000-8000-00000000c604";

    await Effect.runPromise(Effect.scoped(Effect.gen(function* () {
      const testInngest = new Inngest({ id: "uptime-expired-recovery-test" });
      vi.spyOn(testInngest, "send").mockResolvedValue({ ids: [] });
      const services = yield* storeTestCloud({ inngest: testInngest, env: { APP_URL: "https://cloud.example.com" } });
      const provide = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services));

      const ownerId = yield* provide(seedStoreOrganization(prodOrg, { name: "UptimeOrg", slug: "uptimeorg" }));
      const store = yield* provide(cloudStore);
      yield* Effect.promise(() => store.write(prodOrg, { command: "create_project", id: projectId, name: "shop", default_environment: envId }));
      yield* Effect.promise(() => store.write(prodOrg, { command: "create_service", id: svcId, environment: { project: null, environment: null }, name: "api", image: "nginx:1" }));

      const [check] = yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        return yield* drizzle.execute<{ id: string }>(sql`
          insert into uptime_check (organization_id, name, url, environment_id, service_id)
          values (${prodOrg}, 'api', 'https://api.uptimeorg.test/health', ${envId}, ${svcId}) returning id
        `, "objects");
      }));
      if (check === undefined) throw new Error("expected uptime_check row");

      const runStatement = (text: string, values: readonly unknown[]) => provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        return yield* drizzle.execute(
          sql.join(text.split(/\$(\d+)/).map((part, idx) => (idx % 2 === 0 ? sql.raw(part) : sql`${values[Number(part) - 1]}`))),
          "objects",
        );
      }));

      const incidentId = randomUUID();
      const evidence = {
        quorum: { distinctRegions: 2 },
        observations: [{ region: "fra", kind: "confirm", verdict: "fail", status: 503, failedPhase: null, error: null, remoteIp: null, at: "2026-10-15T03:00:00Z" }],
      };
      yield* runStatement(controlPlaneStatements.open, [check.id, 1, incidentId, "2026-10-15T03:00:00Z", evidence, { transition: "opened" }]);
      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`update uptime_alert set created_at = '2026-10-15T03:00:00Z'::timestamptz where incident_id = ${incidentId} and kind = 'opened'`);
      }));
      yield* provide(sendUptimeAlerts(new Date("2026-10-15T03:01:00Z")));

      let feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "uptimeorg" }, new Date("2026-10-15T03:02:00Z")));
      expect(feed.active).toHaveLength(1);
      expect(feed.active[0]?.title).toBe("api is down");

      yield* runStatement(controlPlaneStatements.observedClose, [incidentId, 1, "2026-10-15T03:05:00Z", { kind: "observed" }, { transition: "resolved" }]);
      yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`update uptime_alert set created_at = '2026-10-15T03:05:00Z'::timestamptz where incident_id = ${incidentId} and kind = 'resolved'`);
      }));

      yield* provide(sendUptimeAlerts(new Date("2026-10-15T04:06:00Z")));

      const [resolvedAlert] = yield* provide(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        return yield* drizzle.execute<{ state: string }>(sql`
          select state from uptime_alert where incident_id = ${incidentId} and kind = 'resolved'
        `, "objects");
      }));
      expect(resolvedAlert?.state).toBe("expired");

      feed = yield* provide(listInboxNotifications({ userId: ownerId }, { scope: "organization", organizationSlug: "uptimeorg" }, new Date("2026-10-15T04:07:00Z")));
      expect(feed.active).toHaveLength(0);
      expect(feed.resolved).toHaveLength(1);
      expect(feed.resolved[0]?.title).toBe("api is down");
      expect(feed.resolved[0]?.status).toBe("resolved");
    })));
  }, 60_000);
});

describe("listInboxNotifications performance (EXPLAIN ANALYZE)", () => {
  type PlanNode = {
    "Node Type": string;
    "Relation Name"?: string;
    Plans?: PlanNode[];
  };
  type ExplainJson = Array<{
    Plan: PlanNode;
    "Execution Time": number;
  }>;

  const collectSeqScans = (node: PlanNode, out: string[] = []): string[] => {
    if (node["Node Type"] === "Seq Scan" && node["Relation Name"]) {
      out.push(node["Relation Name"]);
    }
    for (const child of node.Plans ?? []) collectSeqScans(child, out);
    return out;
  };

  it("executes in < 20ms with zero sequential scans on notification or notification_receipt across 500 notifications and 5 orgs", async () => {
    const perfOrgs = [
      "00000000-0000-4000-8000-00000000d001",
      "00000000-0000-4000-8000-00000000d002",
      "00000000-0000-4000-8000-00000000d003",
      "00000000-0000-4000-8000-00000000d004",
      "00000000-0000-4000-8000-00000000d005",
    ] as const;

    const perfUsers = await harness.db.insert(user).values(
      Array.from({ length: 6 }, (_, idx) => ({ email: `perf-${idx}@notifs.test`, name: `Perf User ${idx}` })),
    ).returning({ id: user.id });
    const [perfUser, ...otherUsers] = perfUsers;
    if (perfUser === undefined) throw new Error("expected perf user");
    const userId = perfUser.id;
    await harness.db.insert(organization).values(perfOrgs.map((id, idx) => ({ id, name: `Perf Org ${idx}`, slug: `perf-org-${idx}` })));
    await harness.db.insert(member).values(perfOrgs.map((organizationId) => ({ userId, organizationId, role: "owner" as const })));

    const baseTime = new Date("2026-10-15T00:00:00Z").getTime();
    const kinds: readonly NotificationType[] = ["uptime", "deploy-failed", "upgrade-failed", "crash"];
    const rows = Array.from({ length: 500 }, (_, i) => {
      const orgId = perfOrgs[i % 5] ?? perfOrgs[0];
      const kind = kinds[i % kinds.length] ?? "uptime";
      const status = i < 250 ? ("active" as const) : ("resolved" as const);
      const ts = new Date(baseTime + i * 60_000);
      return {
        organizationId: orgId,
        kind,
        dedupeKey: `perf:${i}`,
        severity: i % 3 === 0 ? ("destructive" as const) : ("warning" as const),
        status,
        title: `Notification ${i}`,
        body: `Body for notification ${i}`,
        target: null,
        resolvedAt: status === "resolved" ? ts : null,
        createdAt: ts,
        updatedAt: ts,
      };
    });
    const inserted = await harness.db.insert(notification).values(rows).returning({ id: notification.id });
    const receiptValues = [
      ...inserted.slice(0, 125).map(({ id }) => ({ notificationId: id, userId, readAt: new Date(baseTime) })),
      ...otherUsers.flatMap((other) => inserted.map(({ id }) => ({ notificationId: id, userId: other.id, readAt: new Date(baseTime) }))),
    ];
    await harness.db.insert(notificationReceipt).values(receiptValues);

    await harness.pool.query("ANALYZE notification");
    await harness.pool.query("ANALYZE notification_receipt");

    const explainQuery = async (query: ReturnType<typeof buildInboxQuery>) => {
      const rows = await run(Effect.gen(function* () {
        const { drizzle } = yield* Database;
        return yield* drizzle.execute<{ "QUERY PLAN": ExplainJson }>(sql`EXPLAIN (ANALYZE, FORMAT JSON) ${query}`, "objects");
      }));
      const plan = rows[0]?.["QUERY PLAN"]?.[0];
      if (plan === undefined) throw new Error("expected EXPLAIN JSON plan");
      const seqScans = collectSeqScans(plan.Plan);
      const execMs = plan["Execution Time"];
      return { seqScans, execMs, plan: plan.Plan };
    };

    for (const [label, orgIds] of [["single-org", [perfOrgs[0]]], ["all-5-orgs", perfOrgs]] as const) {
      for (const status of ["active", "resolved"] as const) {
        const { seqScans, execMs, plan } = await explainQuery(buildInboxQuery(userId, orgIds, NOTIFICATION_TYPE_IDS, status, 25));
        expect(
          seqScans.filter((rel) => rel === "notification" || rel === "notification_receipt"),
          `${label}/${status} had seq scan (${execMs}ms): ${JSON.stringify(plan)}`,
        ).toEqual([]);
        expect(execMs, `${label}/${status} took ${execMs}ms`).toBeLessThan(20);
      }

      const { seqScans, execMs, plan } = await explainQuery(
        buildInboxUnreadSummaryQuery(userId, orgIds, NOTIFICATION_TYPE_IDS, new Date(baseTime + 600 * 60_000)),
      );
      expect(
        seqScans.filter((rel) => rel === "notification" || rel === "notification_receipt"),
        `${label}/unread-summary had seq scan (${execMs}ms): ${JSON.stringify(plan)}`,
      ).toEqual([]);
      expect(execMs, `${label}/unread-summary took ${execMs}ms`).toBeLessThan(20);
    }

    const singleOrgFeed = await run(listInboxNotifications({ userId }, { scope: "organization", organizationSlug: "perf-org-0" }));
    expect(singleOrgFeed.active).toHaveLength(50);
    expect(singleOrgFeed.unreadActiveCount).toBe(25);
    expect(singleOrgFeed.highestUnreadSeverity).toBe("destructive");

    const allFeed = await run(listInboxNotifications({ userId }, { scope: "all" }));
    expect(allFeed.active).toHaveLength(50);
    expect(allFeed.resolved.length).toBeGreaterThan(0);
    expect(allFeed.unreadActiveCount).toBe(125);
    expect(allFeed.highestUnreadSeverity).toBe("destructive");

    for (const orgId of perfOrgs) {
      await harness.db.delete(organization).where(eq(organization.id, orgId));
    }
    for (const u of perfUsers) {
      await harness.db.delete(user).where(eq(user.id, u.id));
    }
  }, 60_000);
});
