import "@tanstack/react-start/server-only";
import type { MachineId, RuntimeView } from "@ployz/sdk";
import { and, eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { degradedSubsystem, serverStatus } from "#/modules/machines/server-status";
import { organizationMachine } from "#/modules/machines/tables";
import {
  emitNotification,
  listActiveNotificationsByKind,
  resolveNotification,
  resolveNotificationIfActive,
} from "#/modules/notifications/notifications.server";
import { announceOpenedIncidents } from "#/modules/notifications/incident-mail.server";
import { organization } from "#/modules/organization/tables";
import { incompleteKeys } from "#/modules/runtime/runtime-view";
import { Database } from "#/server/database.server";

export const SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS = 5 * 60_000;
export const SERVER_OFFLINE_SWEEP_BATCH_LIMIT = 500;

export const serverOfflineDedupeKey = (machineId: string) => `server-offline:${machineId}`;
const legacyServerHeartbeatDedupeKey = (machineId: string) => `server-offline:heartbeat:${machineId}`;
export const serverDegradedDedupeKey = (machineId: string) => `server-degraded:${machineId}`;

const loadOrganizationSlug = Effect.fn("ServerOfflineNotifications.loadOrgSlug")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle
    .select({ slug: organization.slug })
    .from(organization)
    .where(eq(organization.id, organizationId))
    .limit(1);
  return row?.slug ?? null;
});

const loadEnrolledGenerationMachines = Effect.fn("ServerOfflineNotifications.loadGenerationMachines")(function* (
  organizationId: string,
  generation: string,
) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle
    .select({ machineId: organizationMachine.machineId })
    .from(organizationMachine)
    .where(and(eq(organizationMachine.organizationId, organizationId), eq(organizationMachine.clusterKey, generation)));
  return new Set<string>(rows.map((row) => row.machineId));
});

export type SyncServerOfflineOptions = {
  readonly generation?: string;
  readonly now?: Date;
};

export const syncServerOfflineNotifications = Effect.fn("ServerOfflineNotifications.sync")(function* (
  organizationId: string,
  rows: Pick<RuntimeView, "machines" | "incomplete">,
  options: SyncServerOfflineOptions | Date = {},
) {
  const now = options instanceof Date ? options : (options.now ?? new Date());
  const generation = options instanceof Date ? undefined : options.generation;
  const incomplete = new Set<string>(incompleteKeys(rows, "machine"));
  const offline: Array<{ readonly machineId: MachineId; readonly name: string; readonly unanswered: boolean }> = [];
  const online: MachineId[] = [];
  const degraded: Array<{ readonly machineId: MachineId; readonly name: string }> = [];
  const healthy: MachineId[] = [];

  for (const row of rows.machines) {
    if (incomplete.has(row.machine.id)) continue;
    const unanswered = row.heard === "unanswered";
    const status = serverStatus({ membership: row.membership, building: false, unanswered, degraded: degradedSubsystem(row.machine.runtime) });
    if (status === "offline") {
      offline.push({ machineId: row.machine.id, name: row.machine.name || row.machine.id, unanswered });
    } else if (status !== "unknown") {
      online.push(row.machine.id);
      if (status === "degraded") degraded.push({ machineId: row.machine.id, name: row.machine.name || row.machine.id });
      else healthy.push(row.machine.id);
    }
  }

  const active = yield* listActiveNotificationsByKind(organizationId, "server-offline", now);
  if (offline.length === 0 && degraded.length === 0 && active.size === 0) {
    return { emitted: 0, resolved: 0 };
  }

  let organizationSlug: string | null | undefined;
  let enrolledInGeneration: ReadonlySet<string> | undefined;
  let emitted = 0;
  let resolved = 0;
  const targetSlug = (machineId: string) => Effect.gen(function* () {
    if (generation !== undefined) {
      enrolledInGeneration ??= yield* loadEnrolledGenerationMachines(organizationId, generation);
      if (!enrolledInGeneration.has(machineId)) return null;
    }
    organizationSlug ??= yield* loadOrganizationSlug(organizationId);
    return organizationSlug;
  });

  for (const server of offline) {
    const dedupeKey = serverOfflineDedupeKey(server.machineId);
    const legacyKey = legacyServerHeartbeatDedupeKey(server.machineId);
    const title = `${server.name} is offline`;
    const body = server.unanswered
      ? "Ployz Cloud can't reach this server's daemon."
      : "This server stopped answering cluster gossip.";
    const existing = active.get(dedupeKey);
    if (existing !== undefined && existing.severity === "destructive" && existing.title === title && existing.body === body) {
      if (active.has(legacyKey)) {
        yield* resolveNotification(organizationId, legacyKey, now);
      }
      continue;
    }
    const slug = yield* targetSlug(server.machineId);
    if (slug === null) continue;
    const row = yield* emitNotification({
      organizationId,
      kind: "server-offline",
      dedupeKey,
      severity: "destructive",
      title,
      body,
      target: { kind: "server", organizationSlug: slug, machineId: server.machineId },
      resourceKind: "server",
      resourceId: server.machineId,
      countMode: "keep",
      now,
    });
    if (row.inserted) yield* announceOpenedIncidents([row.id]);
    if (active.has(legacyKey)) {
      yield* resolveNotification(organizationId, legacyKey, now);
    }
    emitted += 1;
  }

  for (const server of degraded) {
    const dedupeKey = serverDegradedDedupeKey(server.machineId);
    const title = `${server.name} is degraded`;
    const body = "Storage stopped answering.";
    const existing = active.get(dedupeKey);
    if (existing !== undefined && existing.severity === "warning" && existing.title === title && existing.body === body) continue;
    const slug = yield* targetSlug(server.machineId);
    if (slug === null) continue;
    const row = yield* emitNotification({
      organizationId,
      kind: "server-offline",
      dedupeKey,
      severity: "warning",
      title,
      body,
      target: { kind: "server", organizationSlug: slug, machineId: server.machineId },
      resourceKind: "server",
      resourceId: server.machineId,
      countMode: "keep",
      now,
    });
    if (row.inserted) yield* announceOpenedIncidents([row.id]);
    emitted += 1;
  }

  for (const machineId of online) {
    for (const dedupeKey of [serverOfflineDedupeKey(machineId), legacyServerHeartbeatDedupeKey(machineId)]) {
      if (!active.has(dedupeKey)) continue;
      resolved += yield* resolveNotification(organizationId, dedupeKey, now);
    }
  }

  for (const machineId of healthy) {
    if (!active.has(serverDegradedDedupeKey(machineId))) continue;
    resolved += yield* resolveNotification(organizationId, serverDegradedDedupeKey(machineId), now);
  }

  return { emitted, resolved };
});

export const resolveServerOfflineIfActive = Effect.fn("ServerOfflineNotifications.resolveIfActive")(function* (
  organizationId: string,
  machineId: string,
  now = new Date(),
) {
  const canonical = yield* resolveNotificationIfActive(organizationId, serverOfflineDedupeKey(machineId), now);
  const legacy = yield* resolveNotificationIfActive(organizationId, legacyServerHeartbeatDedupeKey(machineId), now);
  return canonical + legacy;
});

export const sweepSilentServers = Effect.fn("ServerOfflineNotifications.sweepSilent")(function* (
  now = new Date(),
  thresholdMs = SERVER_OFFLINE_HEARTBEAT_THRESHOLD_MS,
  batchLimit = SERVER_OFFLINE_SWEEP_BATCH_LIMIT,
) {
  const limit = Math.max(0, Math.trunc(batchLimit));
  if (limit === 0) return 0;
  const { drizzle } = yield* Database;
  const cutoff = new Date(now.getTime() - thresholdMs).toISOString();
  const at = now.toISOString();
  const rows = yield* drizzle.execute<{ id: string }>(sql`
    insert into notification (
      organization_id, kind, dedupe_key, severity, status, title, body, target,
      resource_kind, resource_id, count, auto_resolve_at, created_at, updated_at
    )
    select
      m.organization_id,
      'server-offline',
      'server-offline:' || m.machine_id,
      'destructive',
      'active',
      coalesce(nullif(m.machine_name, ''), m.machine_id) || ' is offline',
      'This server hasn''t sent a heartbeat recently.',
      jsonb_build_object(
        'kind', 'server',
        'organizationSlug', o.slug,
        'machineId', m.machine_id
      ),
      'server',
      m.machine_id,
      1,
      null,
      ${at}::timestamptz,
      ${at}::timestamptz
    from organization_machine m
    join organization o on o.id = m.organization_id
    where m.observe_seen_at is not null
      and m.observe_seen_at <= ${cutoff}::timestamptz
      and not exists (
        select 1
        from notification n
        where n.organization_id = m.organization_id
          and n.dedupe_key in ('server-offline:' || m.machine_id, 'server-offline:heartbeat:' || m.machine_id)
          and n.status = 'active'
      )
    order by m.observe_seen_at asc, m.organization_id asc, m.machine_id asc
    limit ${limit}
    on conflict (organization_id, dedupe_key) where status = 'active'
    do nothing
    returning id
  `, "objects");
  yield* Effect.forEach(rows, (row) => announceOpenedIncidents([row.id]), { discard: true });
  return rows.length;
});
