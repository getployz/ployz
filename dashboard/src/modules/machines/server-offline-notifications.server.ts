import "@tanstack/react-start/server-only";
import type { MachineId, RuntimeView } from "@ployz/sdk";
import { and, eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { serverStatus } from "#/modules/machines/server-status";
import { organizationMachine } from "#/modules/machines/tables";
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
export const serverHeartbeatOfflineDedupeKey = (machineId: string) => `server-offline:heartbeat:${machineId}`;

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
  let enrolledInGeneration: ReadonlySet<string> | undefined;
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
    if (generation !== undefined) {
      if (enrolledInGeneration === undefined) {
        enrolledInGeneration = yield* loadEnrolledGenerationMachines(organizationId, generation);
      }
      if (!enrolledInGeneration.has(server.machineId)) continue;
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
    const heartbeatKey = serverHeartbeatOfflineDedupeKey(server.machineId);
    if (active.has(heartbeatKey)) {
      yield* resolveNotification(organizationId, heartbeatKey, now);
    }
    emitted += 1;
  }

  for (const machineId of online) {
    const dedupeKey = serverOfflineDedupeKey(machineId);
    if (!active.has(dedupeKey)) continue;
    resolved += yield* resolveNotification(organizationId, dedupeKey, now);
  }

  return { emitted, resolved };
});

export const resolveServerOfflineIfActive = Effect.fn("ServerOfflineNotifications.resolveIfActive")(function* (
  organizationId: string,
  machineId: string,
  now = new Date(),
) {
  return yield* resolveNotificationIfActive(organizationId, serverHeartbeatOfflineDedupeKey(machineId), now);
});

type SilentServerRow = {
  readonly organizationId: string;
  readonly organizationSlug: string;
  readonly machineId: MachineId;
  readonly machineName: string | null;
};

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
          and n.kind = 'server-offline'
          and n.resource_kind = 'server'
          and n.resource_id = m.machine_id
          and n.status = 'active'
      )
  `, "objects");

  if (silent.length === 0) return 0;

  const at = now.toISOString();
  let inserted = 0;
  for (const row of silent) {
    const name = row.machineName || row.machineId;
    const dedupeKey = serverHeartbeatOfflineDedupeKey(row.machineId);
    const targetJson = JSON.stringify({
      kind: "server",
      organizationSlug: row.organizationSlug,
      machineId: row.machineId,
    });
    const rows = yield* drizzle.execute<{ id: string }>(sql`
      insert into notification (
        organization_id, kind, dedupe_key, severity, status, title, body, target,
        resource_kind, resource_id, count, auto_resolve_at, created_at, updated_at
      )
      select
        m.organization_id, 'server-offline', ${dedupeKey}, 'destructive', 'active',
        ${`${name} is offline`}, 'This server hasn''t sent a heartbeat recently.', ${targetJson}::jsonb,
        'server', m.machine_id, 1, null, ${at}::timestamptz, ${at}::timestamptz
      from organization_machine m
      where m.organization_id = ${row.organizationId}::uuid
        and m.machine_id = ${row.machineId}
        and m.observe_seen_at is not null
        and m.observe_seen_at <= ${cutoff}::timestamptz
        and not exists (
          select 1
          from notification n
          where n.organization_id = m.organization_id
            and n.kind = 'server-offline'
            and n.resource_kind = 'server'
            and n.resource_id = m.machine_id
            and n.status = 'active'
        )
      on conflict (organization_id, dedupe_key) where status = 'active'
      do nothing
      returning id
    `, "objects");
    inserted += rows.length;
  }

  return inserted;
});
