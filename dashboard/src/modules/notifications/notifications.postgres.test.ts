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
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { testConfigEnvironment } from "#/test/config-environment";
import { machineId } from "#/test/ids";
import { startPostgresTestHarness, type PostgresTestHarness } from "#/test/postgres";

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
