import "@tanstack/react-start/server-only";
import { eq, gte } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { organizationMachine } from "#/modules/machines/tables";
import { DISK_KINDS, DISK_METRIC } from "#/modules/metrics/metrics-history";
import {
  emitNotification,
  listActiveNotificationsByKind,
  resolveNotification,
} from "#/modules/notifications/notifications.server";
import type { NotificationTarget } from "#/modules/notifications/notification-types";
import { announceOpenedIncident } from "#/modules/notifications/incident-mail.server";
import { classifySpace, spacePercent, spaceSeverity, spaceUsage } from "#/modules/notifications/space-bands";
import { observeConfigured, queryObserveOrg } from "#/modules/observe-store/clickhouse.server";
import { organization } from "#/modules/organization/tables";
import { Database } from "#/server/database.server";

/** A Server whose newest disk reading is older than this is left as it is: its offline alert says more. */
export const SERVER_DISK_READING_MAX_AGE_MS = 15 * 60_000;
const SWEEP_CONCURRENCY = 4;

export const serverDiskSpaceDedupeKey = (machineId: string) => `server-disk-space:${machineId}`;

/** A Server's newest Docker-root reading: the whole disk and what is free on it. */
export type ServerDisk = {
  readonly machineId: string;
  readonly name: string;
  readonly totalBytes: number;
  readonly freeBytes: number;
};

export const syncServerDiskSpaceNotifications = Effect.fn("ServerDiskSpaceNotifications.sync")(function* (
  organizationId: string,
  organizationSlug: string,
  disks: readonly ServerDisk[],
  now: Date,
) {
  const active = yield* listActiveNotificationsByKind(organizationId, "server-disk-space", now);
  let emitted = 0;
  let resolved = 0;
  for (const disk of disks) {
    const dedupeKey = serverDiskSpaceDedupeKey(disk.machineId);
    const used = disk.totalBytes - disk.freeBytes;
    const band = classifySpace(used, disk.totalBytes);
    if (band === "low" && active.has(dedupeKey)) {
      resolved += yield* resolveNotification(organizationId, dedupeKey, now);
      continue;
    }
    if (band !== "high") continue;
    const severity = spaceSeverity(used, disk.totalBytes);
    const title = `${disk.name}'s disk is ${spacePercent(used, disk.totalBytes)}% full`;
    const body = spaceUsage(used, disk.totalBytes);
    const existing = active.get(dedupeKey);
    if (existing !== undefined && existing.severity === severity && existing.title === title && existing.body === body) continue;
    const target: NotificationTarget = { kind: "server", organizationSlug, machineId: disk.machineId };
    const row = yield* emitNotification({
      organizationId,
      kind: "server-disk-space",
      dedupeKey,
      severity,
      title,
      body,
      target,
      resourceKind: "server",
      resourceId: disk.machineId,
      countMode: "keep",
      now,
    });
    if (row.opened) yield* announceOpenedIncident(row.id);
    emitted += 1;
  }
  return { emitted, resolved };
});

const diskReading = Schema.Struct({ machine: Schema.String, total: Schema.Number, free: Schema.Number });

/** Each Machine's newest `total` and `free` since `since`. A Machine missing either is left out, never read as empty. */
const readServerDisks = Effect.fn("ServerDiskSpaceNotifications.read")(function* (organizationId: string, since: number) {
  return yield* queryObserveOrg(organizationId, `
    SELECT ResourceAttributes['ployz.machine'] AS machine,
      argMaxIf(Value, TimeUnix, Attributes['kind'] = '${DISK_KINDS.total}') AS total,
      argMaxIf(Value, TimeUnix, Attributes['kind'] = '${DISK_KINDS.free}') AS free
    FROM otel.otel_metrics_gauge
    WHERE OrgId = {org:String}
      AND MetricName = '${DISK_METRIC}'
      AND Attributes['kind'] IN ('${DISK_KINDS.total}', '${DISK_KINDS.free}')
      AND ResourceAttributes['ployz.machine'] != ''
      AND TimeUnix >= fromUnixTimestamp64Milli({since:Int64})
    GROUP BY machine
    HAVING countIf(Attributes['kind'] = '${DISK_KINDS.total}') > 0 AND countIf(Attributes['kind'] = '${DISK_KINDS.free}') > 0`, new Map([["since", String(since)]]), diskReading);
});

/**
 * Open, update or resolve each enrolled Server's disk alert from its newest disk reading. Only Servers that reported
 * in the last `SERVER_DISK_READING_MAX_AGE_MS` are read, one ClickHouse query per Organization. One Organization's
 * failed read is logged and skipped.
 */
export const sweepServerDiskSpace = Effect.fn("ServerDiskSpaceNotifications.sweep")(function* (now = new Date()) {
  if (!(yield* observeConfigured)) return { emitted: 0, resolved: 0 };
  const since = now.getTime() - SERVER_DISK_READING_MAX_AGE_MS;
  const { drizzle } = yield* Database;
  const machines = yield* drizzle
    .select({
      organizationId: organizationMachine.organizationId,
      slug: organization.slug,
      machineId: organizationMachine.machineId,
      name: organizationMachine.machineName,
    })
    .from(organizationMachine)
    .innerJoin(organization, eq(organization.id, organizationMachine.organizationId))
    .where(gte(organizationMachine.observeSeenAt, new Date(since)));
  const byOrganization = new Map<string, { slug: string; names: Map<string, string> }>();
  for (const machine of machines) {
    const entry = byOrganization.get(machine.organizationId) ?? { slug: machine.slug, names: new Map<string, string>() };
    entry.names.set(machine.machineId, machine.name || machine.machineId);
    byOrganization.set(machine.organizationId, entry);
  }
  const results = yield* Effect.forEach([...byOrganization], ([organizationId, { slug, names }]) => Effect.gen(function* () {
    const readings = yield* readServerDisks(organizationId, since);
    const disks = readings.flatMap((reading): ServerDisk[] => {
      const name = names.get(reading.machine);
      return name === undefined ? [] : [{ machineId: reading.machine, name, totalBytes: reading.total, freeBytes: reading.free }];
    });
    return yield* syncServerDiskSpaceNotifications(organizationId, slug, disks, now);
  }).pipe(Effect.catchCause((cause) => Effect.logWarning("Cannot sweep an Organization's server disks.", { organizationId, cause }).pipe(
    Effect.as({ emitted: 0, resolved: 0 }),
  ))), { concurrency: SWEEP_CONCURRENCY });
  return results.reduce((sum, result) => ({ emitted: sum.emitted + result.emitted, resolved: sum.resolved + result.resolved }), { emitted: 0, resolved: 0 });
});
