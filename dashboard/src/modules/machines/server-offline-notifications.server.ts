import "@tanstack/react-start/server-only";
import type { MachineId, RuntimeView } from "@ployz/sdk";
import { eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { serverStatus } from "#/modules/machines/server-status";
import {
  emitNotification,
  listActiveNotificationsByKind,
  resolveNotification,
  resolveNotificationIfActive,
} from "#/modules/notifications/notifications.server";
import { organization } from "#/modules/organization/tables";
import { incompleteKeys } from "#/modules/runtime/runtime-view";
import { Database } from "#/server/database.server";

export const SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS = 5 * 60_000;

export const serverOfflineDedupeKey = (machineId: string) => `server-offline:${machineId}`;

const loadOrganizationSlug = Effect.fn("ServerOfflineNotifications.loadOrgSlug")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle
    .select({ slug: organization.slug })
    .from(organization)
    .where(eq(organization.id, organizationId))
    .limit(1);
  return row?.slug ?? null;
});

/**
 * Sync `server-offline` notifications from observed runtime machine rows.
 * Healthy ticks with no active alerts perform only a single read and zero writes to `notification`.
 */
export const syncServerOfflineNotifications = Effect.fn("ServerOfflineNotifications.sync")(function* (
  organizationId: string,
  rows: Pick<RuntimeView, "machines" | "incomplete">,
  now = new Date(),
) {
  const incomplete = new Set<string>(incompleteKeys(rows, "machine"));
  const offline: Array<{ readonly machineId: MachineId; readonly name: string; readonly unanswered: boolean }> = [];
  const online: MachineId[] = [];

  for (const row of rows.machines) {
    if (incomplete.has(row.machine.id)) continue;
    const unanswered = row.heard === "unanswered";
    const status = serverStatus({ membership: row.membership, building: false, unanswered });
    if (status === "offline") {
      offline.push({ machineId: row.machine.id, name: row.machine.name || row.machine.id, unanswered });
    } else if (status === "online" || status === "building") {
      online.push(row.machine.id);
    }
  }

  const active = yield* listActiveNotificationsByKind(organizationId, "server-offline", now);
  if (offline.length === 0 && active.size === 0) {
    return { emitted: 0, resolved: 0 };
  }

  let organizationSlug: string | null | undefined;
  let emitted = 0;
  let resolved = 0;

  for (const server of offline) {
    const dedupeKey = serverOfflineDedupeKey(server.machineId);
    const title = `${server.name} is offline`;
    const body = server.unanswered
      ? "Ployz Cloud can't reach this server's daemon."
      : "This server stopped answering cluster gossip.";
    const existing = active.get(dedupeKey);
    if (existing !== undefined && existing.severity === "destructive" && existing.title === title && existing.body === body) {
      continue;
    }
    if (organizationSlug === undefined) {
      organizationSlug = yield* loadOrganizationSlug(organizationId);
    }
    if (organizationSlug === null) break;
    yield* emitNotification({
      organizationId,
      kind: "server-offline",
      dedupeKey,
      severity: "destructive",
      title,
      body,
      target: { kind: "server", organizationSlug, machineId: server.machineId },
      resourceKind: "server",
      resourceId: server.machineId,
      countMode: "keep",
      now,
    });
    emitted += 1;
  }

  for (const machineId of online) {
    const dedupeKey = serverOfflineDedupeKey(machineId);
    if (!active.has(dedupeKey)) continue;
    resolved += yield* resolveNotification(organizationId, dedupeKey, now);
  }

  return { emitted, resolved };
});

/** Resolve an active `server-offline` notification when a machine reports in again; zero writes when healthy. */
export const resolveServerOfflineIfActive = Effect.fn("ServerOfflineNotifications.resolveIfActive")(function* (
  organizationId: string,
  machineId: string,
  now = new Date(),
) {
  return yield* resolveNotificationIfActive(organizationId, serverOfflineDedupeKey(machineId), now);
});

type SilentServerRow = {
  readonly organizationId: string;
  readonly organizationSlug: string;
  readonly machineId: MachineId;
  readonly machineName: string | null;
};

/**
 * Emit `server-offline` notifications for servers that previously sent observe heartbeats and have been silent past
 * `thresholdMs`. Performs zero write queries when no new server has crossed the threshold.
 */
export const sweepSilentServers = Effect.fn("ServerOfflineNotifications.sweepSilent")(function* (
  now = new Date(),
  thresholdMs = SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS,
) {
  const { drizzle } = yield* Database;
  const cutoff = new Date(now.getTime() - thresholdMs).toISOString();
  const silent = yield* drizzle.execute<SilentServerRow>(sql`
    select
      m.organization_id as "organizationId",
      o.slug as "organizationSlug",
      m.machine_id as "machineId",
      m.machine_name as "machineName"
    from organization_machine m
    join organization o on o.id = m.organization_id
    where m.observe_seen_at is not null
      and m.observe_seen_at <= ${cutoff}::timestamptz
      and not exists (
        select 1
        from notification n
        where n.organization_id = m.organization_id
          and n.dedupe_key = 'server-offline:' || m.machine_id
          and n.status = 'active'
      )
  `, "objects");

  for (const row of silent) {
    const name = row.machineName || row.machineId;
    yield* emitNotification({
      organizationId: row.organizationId,
      kind: "server-offline",
      dedupeKey: serverOfflineDedupeKey(row.machineId),
      severity: "destructive",
      title: `${name} is offline`,
      body: "This server hasn't sent a heartbeat recently.",
      target: { kind: "server", organizationSlug: row.organizationSlug, machineId: row.machineId },
      resourceKind: "server",
      resourceId: row.machineId,
      countMode: "keep",
      now,
    });
  }

  return silent.length;
});
