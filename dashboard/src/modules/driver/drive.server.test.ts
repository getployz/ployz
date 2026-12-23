import { describe, expect, it } from "vitest";
import { GITHUB_RULE_WORKFLOW } from "#/modules/github/github-build-workflow";
import type { DriveReport } from "@ployz/sdk";
import { actionsBuilds, ranEverywhere } from "./drive.server";

const encoded = (file: string) => Buffer.from(file, "utf8").toString("base64");

describe("who builds a push", () => {
  it("leaves a push to GitHub Actions only when the commit holds the rule workflow, which runs on push", () => {
    expect(actionsBuilds(encoded(GITHUB_RULE_WORKFLOW))).toBe(true);
    expect(actionsBuilds(encoded(GITHUB_RULE_WORKFLOW.replaceAll("\n", "\r\n")))).toBe(true);
    // A dispatch-only workflow, an edited file and no file run nothing on a push: a Server builds it.
    expect(actionsBuilds(encoded("name: Ployz build\non:\n  workflow_dispatch:\n"))).toBe(false);
    expect(actionsBuilds(encoded(`${GITHUB_RULE_WORKFLOW}# edited\n`))).toBe(false);
    expect(actionsBuilds(undefined)).toBe(false);
  });
});

describe("what a Deploy shipped leaves staging", () => {
  const run = (ended: DriveReport["deploys"][number]["ended"]) => ranEverywhere({ namespace: "shop", ended });
  const deployed = { status: "deployed", outcome: { type: "success" }, partial: [], unreached: [], left_behind: [] } as unknown as
    Extract<DriveReport["deploys"][number]["ended"], { status: "deployed" }>;

  it("only once no silent Server may still run an old copy, which would bring the old count back", () => {
    expect(run(deployed)).toBe(true);
    expect(run({ ...deployed, left_behind: ["m2"] })).toBe(false);
    expect(run({ status: "unchanged", left_behind: [] })).toBe(true);
    expect(run({ status: "unchanged", left_behind: ["m2"] })).toBe(false);
  });
});
