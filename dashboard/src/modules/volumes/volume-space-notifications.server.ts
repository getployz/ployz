import "@tanstack/react-start/server-only";
import type { MachineId, RuntimeView } from "@ployz/sdk";
import { and, eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { parseErrorEvidence } from "#/modules/inngest/error-evidence";
import { organizationMachine } from "#/modules/machines/tables";
import {
  emitNotification,
  listActiveNotificationsByKind,
  resolveNotification,
} from "#/modules/notifications/notifications.server";
import type { NotificationSeverity, NotificationTarget } from "#/modules/notifications/notification-types";
import { organization } from "#/modules/organization/tables";
import { parseDockerVolumeName } from "#/modules/runtime/naming";
import { incompleteKeys } from "#/modules/runtime/runtime-view";
import { Database } from "#/server/database.server";

export const VOLUME_SPACE_HIGH_PERCENT = 90;
export const VOLUME_SPACE_LOW_PERCENT = 80;
export const VOLUME_SPACE_CRITICAL_PERCENT = 95;

export const volumeSpaceDedupeKey = (volumeId: string) => `volume-space:${volumeId}`;

export type VolumeSpaceBand = "high" | "deadband" | "low" | "ignore";

export function classifyVolumeSpace(usedBytes: number, boundBytes: number): VolumeSpaceBand {
  if (!Number.isFinite(usedBytes) || !Number.isFinite(boundBytes) || boundBytes <= 0 || usedBytes < 0) {
    return "ignore";
  }
  if (usedBytes * 100 >= boundBytes * VOLUME_SPACE_HIGH_PERCENT) return "high";
  if (usedBytes * 100 < boundBytes * VOLUME_SPACE_LOW_PERCENT) return "low";
  return "deadband";
}

function formatGigabytes(bytes: number): string {
  const gb = bytes / 1_000_000_000;
  return gb >= 10 ? gb.toFixed(1).replace(/\.0$/u, "") : gb.toFixed(2).replace(/\.?0+$/u, "");
}

type VolumeMetadata = {
  readonly name: string;
  readonly project: string;
  readonly environment: string;
};

const isUndefinedTableError = (error: Error) => parseErrorEvidence(error).code === "42P01";

const loadOrganizationSlug = Effect.fn("VolumeSpaceNotifications.loadOrgSlug")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle
    .select({ slug: organization.slug })
    .from(organization)
    .where(eq(organization.id, organizationId))
    .limit(1);
  return row?.slug ?? null;
});

const generationIsCurrent = Effect.fn("VolumeSpaceNotifications.generationCurrent")(function* (
  organizationId: string,
  generation: string,
) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle
    .select({ machineId: organizationMachine.machineId })
    .from(organizationMachine)
    .where(and(eq(organizationMachine.organizationId, organizationId), eq(organizationMachine.clusterKey, generation)))
    .limit(1);
  return row !== undefined;
});

const loadVolumeMetadata = Effect.fn("VolumeSpaceNotifications.loadMetadata")(function* (
  organizationId: string,
  namespace: string | null,
  volumeId: string,
) {
  if (namespace === null) return null;
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.execute<VolumeMetadata>(sql`
    select
      coalesce(a.node::jsonb->>'name', ${volumeId}) as "name",
      p.name as "project",
      e.name as "environment"
    from config_namespace n
    join config_environment e on e.id = n.environment_id
    join config_project p on p.id = e.project_id
    join config_applied a
      on a.organization_id = n.organization_id
      and a.environment_id = n.environment_id
      and a.node_id = ${volumeId}
      and a.node_type = 'volume'
    where n.organization_id = ${organizationId}
      and n.namespace = ${namespace}
    limit 1
  `, "objects").pipe(Effect.catchIf(isUndefinedTableError, () => Effect.succeed<VolumeMetadata[]>([])));
  return row ?? null;
});

type ObservedVolume = {
  readonly volumeId: string;
  readonly namespace: string | null;
  readonly machineId: MachineId;
  readonly usedBytes: number;
  readonly boundBytes: number;
};

export type SyncVolumeSpaceOptions = {
  readonly generation?: string;
  readonly now?: Date;
};

export const syncVolumeSpaceNotifications = Effect.fn("VolumeSpaceNotifications.sync")(function* (
  organizationId: string,
  rows: Pick<RuntimeView, "volumes" | "incomplete">,
  options: SyncVolumeSpaceOptions | Date = {},
) {
  const now = options instanceof Date ? options : (options.now ?? new Date());
  const generation = options instanceof Date ? undefined : options.generation;
  const incomplete = new Set<string>(incompleteKeys(rows, "volume"));
  const byVolume = new Map<string, ObservedVolume>();

  for (const volume of rows.volumes) {
    if (incomplete.has(`${volume.id.machine_id}/${volume.id.name}`)) continue;
    if (volume.storage.kind !== "provisioned") continue;
    if (volume.storage.role === "slot") continue;
    if (volume.storage.bound_bytes <= 0) continue;

    const parsed = parseDockerVolumeName(volume.id.name);
    const volumeId = parsed?.volumeId ?? volume.id.name;
    const candidate: ObservedVolume = {
      volumeId,
      namespace: parsed?.namespace ?? null,
      machineId: volume.id.machine_id,
      usedBytes: volume.storage.used_bytes,
      boundBytes: volume.storage.bound_bytes,
    };
    const prev = byVolume.get(volumeId);
    if (prev === undefined || candidate.usedBytes * prev.boundBytes > prev.usedBytes * candidate.boundBytes) {
      byVolume.set(volumeId, candidate);
    }
  }

  const high: ObservedVolume[] = [];
  const low: ObservedVolume[] = [];
  for (const entry of byVolume.values()) {
    const band = classifyVolumeSpace(entry.usedBytes, entry.boundBytes);
    if (band === "high") high.push(entry);
    else if (band === "low") low.push(entry);
  }

  const active = yield* listActiveNotificationsByKind(organizationId, "volume-space", now);
  if (high.length === 0 && active.size === 0) {
    return { emitted: 0, resolved: 0 };
  }

  let organizationSlug: string | null | undefined;
  let currentGeneration: boolean | undefined;
  let emitted = 0;
  let resolved = 0;

  for (const entry of high) {
    const dedupeKey = volumeSpaceDedupeKey(entry.volumeId);
    const percent = Math.min(100, Math.floor((entry.usedBytes * 100) / entry.boundBytes));
    const severity: NotificationSeverity =
      entry.usedBytes * 100 >= entry.boundBytes * VOLUME_SPACE_CRITICAL_PERCENT ? "destructive" : "warning";
    const metadata = yield* loadVolumeMetadata(organizationId, entry.namespace, entry.volumeId);
    const label = metadata?.name ?? entry.volumeId;
    const title = `${label} is ${percent}% full`;
    const usage = `${formatGigabytes(entry.usedBytes)} GB of ${formatGigabytes(entry.boundBytes)} GB used.`;
    const body = metadata ? `${metadata.project} / ${metadata.environment} · ${usage}` : usage;

    const existing = active.get(dedupeKey);
    if (existing !== undefined && existing.severity === severity && existing.title === title && existing.body === body) {
      continue;
    }
    if (generation !== undefined) {
      if (currentGeneration === undefined) {
        currentGeneration = yield* generationIsCurrent(organizationId, generation);
      }
      if (!currentGeneration) break;
    }
    if (organizationSlug === undefined) {
      organizationSlug = yield* loadOrganizationSlug(organizationId);
    }
    if (organizationSlug === null) break;

    const target: NotificationTarget = metadata !== null
      ? {
          kind: "volume",
          organizationSlug,
          project: metadata.project,
          environment: metadata.environment,
          volumeId: entry.volumeId,
        }
      : {
          kind: "server",
          organizationSlug,
          machineId: entry.machineId,
        };

    yield* emitNotification({
      organizationId,
      kind: "volume-space",
      dedupeKey,
      severity,
      title,
      body,
      target,
      resourceKind: "volume",
      resourceId: entry.volumeId,
      countMode: "keep",
      now,
    });
    emitted += 1;
  }

  for (const entry of low) {
    const dedupeKey = volumeSpaceDedupeKey(entry.volumeId);
    if (!active.has(dedupeKey)) continue;
    resolved += yield* resolveNotification(organizationId, dedupeKey, now);
  }

  return { emitted, resolved };
});
