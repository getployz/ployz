import { lossMoment } from "#/utils/relative-time";
import type { Placed, Places, VolumeListing } from "@ployz/sdk";

export function size(bytes: number) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return `${value.toFixed(1).replace(/\.0$/u, "")} ${units[unit]}`;
}

export function usedText({ usage }: Places) {
  if (usage === null) return null;
  return usage.limit_bytes === null ? size(usage.used_bytes) : `${size(usage.used_bytes)} of ${size(usage.limit_bytes)}`;
}

export type PlaceLook = { readonly dot: "success" | "info" | "warning" | "destructive"; readonly busy: boolean };

export function placeLook({ state, tone }: Placed): PlaceLook {
  if (state.startsWith("Lagging")) return { dot: "warning", busy: false };
  if (tone === "good") return { dot: "success", busy: false };
  if (tone === "bad") return { dot: "destructive", busy: false };
  const busy = state.startsWith("Copying");
  return { dot: busy ? "info" : "warning", busy };
}

export const unprotected = ({ mirrors }: Places) => mirrors.every((mirror) => mirror.state.startsWith("Not protected"));

export function recoveryService(volume: VolumeListing, volumes: readonly VolumeListing[]) {
  const mounted = volume.mounts.length === 1 ? volume.mounts[0]?.service ?? null : null;
  if (mounted !== null) return mounted;
  const moved = volumes.find((other) => other.restore?.moved === true && other.restore.from === volume.name);
  return moved?.mounts.length === 1 ? moved.mounts[0]?.service ?? null : null;
}

export const handoffName = (volume: { readonly name: string; readonly dockerVolume: string; readonly movedFrom: string | null }, listings: readonly VolumeListing[]) =>
  listings.some((other) => other.restore?.moved === true && other.restore.from === volume.name) ? volume.dockerVolume : volume.movedFrom ?? volume.dockerVolume;

export const notInUseOn = (places: Places) =>
  places.server === null && places.silent.length === 0 ? places.not_in_use[0]?.server ?? null : null;

export const DOT_CLASSES = {
  success: "bg-success", info: "bg-info", warning: "bg-warning", destructive: "bg-destructive",
} as const satisfies Record<PlaceLook["dot"], string>;

export const restoreSource = (restore: NonNullable<VolumeListing["restore"]>) =>
  [restore.from, lossMoment(new Date(restore.at * 1000))].filter(Boolean).join(" · ");
