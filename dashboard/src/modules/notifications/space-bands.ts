import type { NotificationSeverity } from "#/modules/notifications/notification-types";

/** A space alert opens at this share of a disk used, turns destructive at the critical share, and resolves below the low one. */
export const SPACE_HIGH_PERCENT = 90;
export const SPACE_LOW_PERCENT = 80;
export const SPACE_CRITICAL_PERCENT = 95;

export type SpaceBand = "high" | "deadband" | "low" | "ignore";

export function classifySpace(usedBytes: number, totalBytes: number): SpaceBand {
  if (!Number.isFinite(usedBytes) || !Number.isFinite(totalBytes) || totalBytes <= 0 || usedBytes < 0) {
    return "ignore";
  }
  if (usedBytes * 100 >= totalBytes * SPACE_HIGH_PERCENT) return "high";
  if (usedBytes * 100 < totalBytes * SPACE_LOW_PERCENT) return "low";
  return "deadband";
}

export const spacePercent = (usedBytes: number, totalBytes: number) => Math.min(100, Math.floor((usedBytes * 100) / totalBytes));

export const spaceSeverity = (usedBytes: number, totalBytes: number): NotificationSeverity =>
  usedBytes * 100 >= totalBytes * SPACE_CRITICAL_PERCENT ? "destructive" : "warning";

const gigabytes = (bytes: number): string => {
  const gb = bytes / 1_000_000_000;
  return gb >= 10 ? gb.toFixed(1).replace(/\.0$/u, "") : gb.toFixed(2).replace(/\.?0+$/u, "");
};

export const spaceUsage = (usedBytes: number, totalBytes: number) => `${gigabytes(usedBytes)} GB of ${gigabytes(totalBytes)} GB used.`;
