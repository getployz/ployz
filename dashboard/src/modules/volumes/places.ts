import { lossMoment } from "#/utils/relative-time";
import type { Placed, Places, VolumeListing } from "@ployz/sdk";

/** Bytes as the CLI prints them (`handlers::shared::disk::size`): `4.4 GB`, `930 MB`. */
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

/** `4.4 GB of 8 GB`, as the CLI's `used` reads before its snapshots. */
export function usedText({ usage }: Places) {
  if (usage === null) return null;
  return usage.limit_bytes === null ? size(usage.used_bytes) : `${size(usage.used_bytes)} of ${size(usage.limit_bytes)}`;
}

export type PlaceLook = { readonly dot: "success" | "info" | "warning" | "destructive"; readonly busy: boolean };

/**
 * A copy still arriving is work in flight; one with no point yet, or Lagging behind, needs attention; the Engine's tone
 * says the rest.
 */
export function placeLook({ state, tone }: Placed): PlaceLook {
  if (state.startsWith("Lagging")) return { dot: "warning", busy: false };
  if (tone === "good") return { dot: "success", busy: false };
  if (tone === "bad") return { dot: "destructive", busy: false };
  const busy = state.startsWith("Copying");
  return { dot: busy ? "info" : "warning", busy };
}

/** Whether no Mirror holds a point yet: the CLI's protection reads "Not protected yet" exactly then. */
export const unprotected = ({ mirrors }: Places) => mirrors.every((mirror) => mirror.state.startsWith("Not protected"));

/** The Server keeping a Volume nothing writes any more, as a move leaves its old one; null while a Server writes it or one went silent. */
export const notInUseOn = (places: Places) =>
  places.server === null && places.silent.length === 0 ? places.not_in_use[0]?.server ?? null : null;

export const DOT_CLASSES = {
  success: "bg-success", info: "bg-info", warning: "bg-warning", destructive: "bg-destructive",
} as const satisfies Record<PlaceLook["dot"], string>;

/** Where a staged restore's data comes from, in words: "pg-data · 08:59". */
export const restoreSource = (restore: NonNullable<VolumeListing["restore"]>) =>
  [restore.from, lossMoment(new Date(restore.at * 1000))].filter(Boolean).join(" · ");
