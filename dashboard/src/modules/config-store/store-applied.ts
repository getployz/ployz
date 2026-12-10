import type { AppliedSummary, JsonValue } from "@ployz/sdk";
import { settingText } from "./store-services";

const shortCommit = (commit: string) => commit.slice(0, 7);

export const appliedFrom = (applied: AppliedSummary) => applied.commit ? shortCommit(applied.commit) : applied.source;

export function appliedMessage(applied: AppliedSummary | null, lastDeployedAt: number | undefined) {
  if (applied === null || lastDeployedAt === undefined || applied.at <= lastDeployedAt) return "";
  return applied.commit ? `ployz.ts @ ${shortCommit(applied.commit)}` : "ployz.ts";
}

export function fileSetsLine(sets: JsonValue | undefined, current: JsonValue | undefined, shown: (value: JsonValue) => string = settingText) {
  if (sets === undefined || shown(sets) === shown(current ?? null)) return undefined;
  return `ployz.ts sets ${shown(sets) || "none"}`;
}

export const hoverTitle = (...lines: readonly (string | undefined)[]) => lines.filter(Boolean).join("\n") || undefined;
