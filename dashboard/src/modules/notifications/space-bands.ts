import type { NotificationSeverity } from "#/modules/notifications/notification-types";
import { bytesText } from "#/lib/size";

export const SPACE_OPEN_PERCENT = 90;
export const SPACE_RESOLVE_PERCENT = 80;
export const SPACE_DESTRUCTIVE_PERCENT = 95;

export type SpaceBand = "high" | "deadband" | "low" | "ignore";

export function classifySpace(usedBytes: number, totalBytes: number): SpaceBand {
  if (!Number.isFinite(usedBytes) || !Number.isFinite(totalBytes) || totalBytes <= 0 || usedBytes < 0) {
    return "ignore";
  }
  if (usedBytes * 100 >= totalBytes * SPACE_OPEN_PERCENT) return "high";
  if (usedBytes * 100 < totalBytes * SPACE_RESOLVE_PERCENT) return "low";
  return "deadband";
}

export const spacePercent = (usedBytes: number, totalBytes: number) => Math.min(100, Math.floor((usedBytes * 100) / totalBytes));

export const spaceSeverity = (usedBytes: number, totalBytes: number): NotificationSeverity =>
  usedBytes * 100 >= totalBytes * SPACE_DESTRUCTIVE_PERCENT ? "destructive" : "warning";

export const spaceUsage = (usedBytes: number, totalBytes: number) => `${bytesText(usedBytes)} of ${bytesText(totalBytes)} used.`;
