import type { AppliedSummary } from "@ployz/sdk";
import { shortSha } from "#/lib/short-sha";


export const appliedFrom = (applied: AppliedSummary) => applied.commit ? shortSha(applied.commit) : applied.source;

export function appliedMessage(applied: AppliedSummary | null, lastDeployedAt: number | undefined) {
  if (applied === null || lastDeployedAt === undefined || applied.at <= lastDeployedAt) return "";
  return applied.commit ? `ployz.ts @ ${shortSha(applied.commit)}` : "ployz.ts";
}
