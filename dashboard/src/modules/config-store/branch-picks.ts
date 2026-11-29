import type { BranchPlanView, BranchPreset } from "@ployz/sdk";

export const presetTitles = {
  only: "Only what changes",
  uses: "Plus what it uses",
  all: "Everything",
} satisfies Record<BranchPreset, string>;

export const ownLineages = (plan: BranchPlanView) => plan.nodes.filter((node) => node.role === "own").map((node) => node.name);
