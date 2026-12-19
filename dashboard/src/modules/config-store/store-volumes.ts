import type { VolumeKind } from "@ployz/sdk";
import { Option, Schema } from "effect";
import { settingRowsByService, settingText } from "./store-services";
import { isMountSetting, mountPath, mountVolumeOf } from "./setting-paths";
import { type Change, type ConfigCommand, type DiffView, type EnvironmentRef, type EnvironmentView, type ServiceListing, type SettingRow, type VolumeListing } from "#/modules/config-store/store-view-types";

/** Mounts `volume` on `service` at `path`, or detaches it (`null`), which keeps the Volume and its data. */
export function mountChange(service: string, volume: string, path: string | null): Change {
  const at = mountPath(service, volume);
  return path === null ? { op: "unset", path: at } : { op: "set", path: at, value: path };
}

const mountRowsCache = new WeakMap<EnvironmentView, Map<string, Map<string, SettingRow>>>();

function mountRowsByVolume(view: EnvironmentView) {
  const cached = mountRowsCache.get(view);
  if (cached) return cached;
  const byVolume = new Map<string, Map<string, SettingRow>>();
  for (const [serviceName, rows] of settingRowsByService(view)) {
    for (const [setting, row] of rows) {
      if (!isMountSetting(setting)) continue;
      const volumeName = mountVolumeOf(setting);
      let byService = byVolume.get(volumeName);
      if (!byService) {
        byService = new Map();
        byVolume.set(volumeName, byService);
      }
      if (!byService.has(serviceName)) byService.set(serviceName, row);
    }
  }
  mountRowsCache.set(view, byVolume);
  return byVolume;
}

const effectiveVolumesCache = new WeakMap<
  EnvironmentView,
  WeakMap<readonly VolumeListing[], WeakMap<readonly ServiceListing[], VolumeListing[]>>
>();

/** Listings with the writer's pending mount Settings, including new and unset rows. */
export function effectiveVolumes(volumes: readonly VolumeListing[], services: readonly ServiceListing[], view: EnvironmentView): VolumeListing[] {
  let byVolumes = effectiveVolumesCache.get(view);
  let byServices = byVolumes?.get(volumes);
  const cached = byServices?.get(services);
  if (cached) return cached;

  const activeServiceIndex = new Map<string, number>();
  for (let i = 0; i < services.length; i++) {
    const service = services[i];
    if (service && service.change !== "delete" && !activeServiceIndex.has(service.name)) {
      activeServiceIndex.set(service.name, i);
    }
  }
  const mountsByVolume = mountRowsByVolume(view);

  const result = volumes.map((volume) => {
    if (volume.change === "delete") return { ...volume, mounts: [] };
    const byService = new Map<string, string>();
    for (const mount of volume.mounts) {
      if (activeServiceIndex.has(mount.service) && !byService.has(mount.service)) {
        byService.set(mount.service, mount.path);
      }
    }
    const volumeRows = mountsByVolume.get(volume.name);
    if (volumeRows) {
      for (const [serviceName, row] of volumeRows) {
        if (!activeServiceIndex.has(serviceName)) continue;
        const path = settingText(row.value ?? row.default);
        if (path) byService.set(serviceName, path);
        else byService.delete(serviceName);
      }
    }
    const mounts = [...byService].map(([service, path]) => ({ service, path }));
    if (mounts.length > 1) {
      mounts.sort((a, b) => (activeServiceIndex.get(a.service) ?? 0) - (activeServiceIndex.get(b.service) ?? 0));
    }
    return { ...volume, mounts };
  });

  if (!byVolumes) {
    byVolumes = new WeakMap();
    effectiveVolumesCache.set(view, byVolumes);
  }
  if (!byServices) {
    byServices = new WeakMap();
    byVolumes.set(volumes, byServices);
  }
  byServices.set(services, result);
  return result;
}

/** Mounts of `volume` that the next Deploy removes, by Service and deployed path: detached, their data kept. */
export function detachedMounts(diff: DiffView, volume: string) {
  return diff.changes.flatMap((node) => node.type !== "service" ? [] : node.settings.flatMap((row) =>
    row.path === mountPath(node.name, volume) && row.after === null && row.before !== null
      ? [{ service: node.name, path: settingText(row.before) }]
      : []));
}

/** Why a mount path won't do, before the Store says so: it must be absolute. */
export function mountPathError(path: string) {
  return path.startsWith("/") ? null : "Use an absolute path, such as /data.";
}

/** The command that creates a Volume with the id the caller minted, mounted nowhere yet. */
export function createVolumeCommand(id: string, environment: EnvironmentRef, name: string, storage: VolumeKind): ConfigCommand & { command: "create_volume" } {
  // The Store checks the id is a UUID.
  return { command: "create_volume", id, environment, name, storage, mounts: [] };
}

export const GB = 1_000_000_000;

/** A new Volume's managed limit in GB, as the Store defaults one (`VolumeKind::provisioned_default`). */
export const DEFAULT_VOLUME_GB = "5";

/**
 * Invalid managed limits never become an implicit Docker opt-out. GB are decimal and read exactly, to the byte: no
 * floating point between what was typed and what is stored.
 */
export function volumeStorage(managed: boolean, sizeGB: string): VolumeKind | null {
  if (!managed) return { kind: "docker" };
  const typed = /^(\d+)(?:\.(\d{1,9}))?$/.exec(sizeGB.trim().replace(/^\./u, "0."));
  if (!typed) return null;
  const maximumBytes = Number(typed[1]) * GB + Number((typed[2] ?? "").padEnd(9, "0"));
  return Number.isSafeInteger(maximumBytes) && maximumBytes >= 1_000_000 ? { kind: "provisioned", maximumBytes } : null;
}

/** A byte count in decimal GB, exactly: 1001000000 is "1.001". */
export function gigabytes(bytes: number) {
  const fraction = String(bytes % GB).padStart(9, "0").replace(/0+$/, "");
  return fraction ? `${Math.floor(bytes / GB)}.${fraction}` : String(Math.floor(bytes / GB));
}

export function volumeStorageText(storage: VolumeKind) {
  return storage.kind === "provisioned" ? `${gigabytes(storage.maximumBytes)} GB limit` : "Docker volume";
}

const decodeVolumeLoss = Schema.decodeUnknownOption(Schema.Struct({
  volumes: Schema.Array(Schema.Struct({
    name: Schema.String,
    deletes: Schema.Array(Schema.Struct({ machine_id: Schema.String })),
    /** Cloud's admission sets it; the Store's own refusal never drops writes, so it omits it. */
    loss: Schema.optional(Schema.Literals(["data", "writes"])),
    /** A restore's point, in seconds: the writes after it are what goes. */
    after: Schema.optional(Schema.Number),
  })),
  accept: Schema.Array(Schema.String),
  version: Schema.String,
}));

/**
 * What a Deploy the Store refused with `confirmation_required` would delete: each Volume whose data the Servers hold,
 * with those Servers, and what to send back to accept exactly that. Null for any other refusal.
 */
export function volumeLoss(refusal: { code: string; details: unknown }) {
  if (refusal.code !== "confirmation_required") return null;
  return Option.getOrNull(decodeVolumeLoss(refusal.details));
}

export type VolumeLoss = NonNullable<ReturnType<typeof volumeLoss>>;
