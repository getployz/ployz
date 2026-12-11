import type { AppliedSummary } from "@ployz/sdk";

const shortCommit = (commit: string) => commit.slice(0, 7);

export const appliedFrom = (applied: AppliedSummary) => applied.commit ? shortCommit(applied.commit) : applied.source;

export function appliedMessage(applied: AppliedSummary | null, lastDeployedAt: number | undefined) {
  if (applied === null || lastDeployedAt === undefined || applied.at <= lastDeployedAt) return "";
  return applied.commit ? `ployz.ts @ ${shortCommit(applied.commit)}` : "ployz.ts";
}
