import type { MachineId, TrashEntry } from "@ployz/sdk";
import { parseDockerVolumeName } from "#/modules/runtime/naming";
type VolumeListing = { id: string; name: string; origin: string };
type BornVolume = VolumeListing;
/** A Namespace an Environment owns, and whether it sits in Trash. */
export type OwnedNamespace = { namespace: string; project: string; environment: string; trashed?: boolean };
/** A Project, or one of its Environments, in Trash. */
export type Trashed = { project: string; environment: string | null };

export type TrashOwner =
  | {
      readonly kind: "trashed_scope";
      readonly project: string;
      /** Null when the whole project is in Org Trash; set when only that environment is in Org Trash. */
      readonly environment: string | null;
      readonly targetEnvironment: string;
      readonly volumeName: string | null;
      readonly volumeExists: boolean;
    }
  | {
      readonly kind: "live_environment";
      readonly project: string;
      readonly environment: string;
      readonly volumeName: string | null;
      readonly volumeExists: boolean;
    }
  | {
      readonly kind: "deleted_project";
      readonly namespace: string;
    };

export type EnrichedTrashEntry = {
  readonly entry: TrashEntry;
  readonly server: { readonly id: MachineId; readonly name: string; readonly canRestoreInto: boolean };
  readonly owner: TrashOwner;
};

export type NamespaceVolumes = {
  readonly volumes: readonly Pick<VolumeListing, "id" | "name" | "origin">[];
  readonly everBorn: readonly Pick<BornVolume, "id" | "name" | "origin">[];
};

export type TrashOwnershipContext = {
  readonly namespaces: readonly Pick<OwnedNamespace, "namespace" | "project" | "environment" | "trashed">[];
  readonly trashed: readonly Pick<Trashed, "project" | "environment">[];
  readonly volumesByNamespace: ReadonlyMap<string, NamespaceVolumes>;
};

export function classifyTrashEntry(entry: TrashEntry, context: TrashOwnershipContext): TrashOwner {
  const parsed = parseDockerVolumeName(entry.name);
  if (parsed === null) return { kind: "deleted_project", namespace: entry.name };
  const owned = context.namespaces.find((candidate) => candidate.namespace === parsed.namespace);
  if (owned === undefined) return { kind: "deleted_project", namespace: parsed.namespace };

  const stored = context.volumesByNamespace.get(owned.namespace);
  const origin = entry.origin ?? null;
  const liveMatch = stored?.volumes.find((volume) => volume.id === parsed.volumeId || (origin !== null && volume.origin === origin));
  const everBornMatch = stored?.everBorn.find((volume) => volume.id === parsed.volumeId || (origin !== null && volume.origin === origin));
  const volumeName = liveMatch?.name ?? everBornMatch?.name ?? null;
  const volumeExists = stored?.volumes.some((volume) => volume.id === parsed.volumeId) ?? false;

  const projectTrashed = context.trashed.some((item) => item.project === owned.project && item.environment === null);
  const environmentTrashed = context.trashed.some((item) => item.project === owned.project && item.environment === owned.environment);
  if (owned.trashed === true || projectTrashed || environmentTrashed) {
    return {
      kind: "trashed_scope",
      project: owned.project,
      environment: projectTrashed ? null : owned.environment,
      targetEnvironment: owned.environment,
      volumeName,
      volumeExists,
    };
  }

  return {
    kind: "live_environment",
    project: owned.project,
    environment: owned.environment,
    volumeName,
    volumeExists,
  };
}

export function restoresWithScopeDeploy(item: {
  readonly entry: Pick<TrashEntry, "place">;
  readonly owner: TrashOwner;
}): boolean {
  return item.owner.kind === "trashed_scope" && item.entry.place === "root" && item.owner.volumeExists;
}

export type TrashEntryTitle = { readonly title: string; readonly isMachineName: boolean };

export function trashEntryTitle(entry: Pick<TrashEntry, "name">, owner: TrashOwner): TrashEntryTitle {
  if (owner.kind !== "deleted_project" && owner.volumeName !== null) {
    return { title: owner.volumeName, isMachineName: false };
  }
  return { title: entry.name, isMachineName: true };
}

const when = (unixSeconds: number) =>
  new Date(unixSeconds * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

/** When the entry was deleted, and what ends its stay: a date, or a person when it waits for one. */
export function trashStay(entry: Pick<TrashEntry, "trashed_at" | "expires_at" | "waits">): readonly [string, string] {
  return [
    `Deleted ${when(entry.trashed_at)}`,
    entry.waits === true ? "Kept until you delete it" : `Kept until ${when(entry.expires_at)}`,
  ];
}

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/iu;

function sanitizeVolumeNameBase(raw: string): string {
  const cleaned = raw
    .toLowerCase()
    .replace(/[^a-z0-9-]+/gu, "-")
    .replace(/^-+|-+$/gu, "")
    .slice(0, 32)
    .replace(/-+$/gu, "");
  return cleaned.length === 0 ? "volume" : cleaned;
}

export function defaultRestoredTrashName(
  entry: Pick<TrashEntry, "name">,
  owner: TrashOwner,
  taken: ReadonlySet<string>,
): string {
  const known = owner.kind !== "deleted_project" ? owner.volumeName : null;
  const parsed = parseDockerVolumeName(entry.name);
  const rawFallback = parsed !== null && UUID_PATTERN.test(parsed.volumeId)
    ? parsed.namespace
    : (parsed?.volumeId ?? entry.name);
  const base = sanitizeVolumeNameBase(known ?? rawFallback);
  if (known !== null && !taken.has(base)) return base;
  const restored = `${base}-restored`;
  if (!taken.has(restored)) return restored;
  for (let n = 2; ; n += 1) {
    const candidate = `${restored}-${n}`;
    if (!taken.has(candidate)) return candidate;
  }
}

const DEFAULT_RESTORE_BOUND_BYTES = 5_000_000_000;
const MIN_RESTORE_BOUND_BYTES = 1_000_000;

export function restoreTrashBound(entry: Pick<TrashEntry, "bound_bytes" | "used_bytes">): number {
  const base = entry.bound_bytes ?? Math.max(entry.used_bytes, DEFAULT_RESTORE_BOUND_BYTES);
  return Math.max(base, entry.used_bytes, MIN_RESTORE_BOUND_BYTES);
}

/**
 * Refusal message for an in-place Server Trash restore, or `null` when the entry still maps to an
 * active Volume in a live Environment (where in-place restore / `--replace` is valid).
 */
export function guardRestoreEntryMessage(entryName: string, owner: TrashOwner): string | null {
  if (owner.kind === "trashed_scope") {
    const place = owner.environment === null ? owner.project : `${owner.project}/${owner.environment}`;
    return `${entryName} belongs to ${place}, which is in Trash. Restore ${place} from Organization Settings → Trash and deploy it instead.`;
  }
  if (owner.kind === "deleted_project") {
    return `${entryName} belongs to a project Cloud doesn't know. Cloud can't restore it in place.`;
  }
  if (!owner.volumeExists) {
    const label = owner.volumeName ?? entryName;
    return `Cloud can't tell whether ${label} still belongs to a Volume in ${owner.project}/${owner.environment}, so it won't restore it in place.`;
  }
  return null;
}
