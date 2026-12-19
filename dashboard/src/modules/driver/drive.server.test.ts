import { describe, expect, it } from "vitest";
import { GITHUB_BUILD_WORKFLOW, GITHUB_RULE_WORKFLOW } from "#/modules/github/github-build-workflow";
import { actionsBuilds } from "./drive.server";

const encoded = (file: string) => Buffer.from(file, "utf8").toString("base64");

describe("who builds a push", () => {
  it("leaves a push to GitHub Actions only when the commit holds the rule workflow, which runs on push", () => {
    expect(actionsBuilds(encoded(GITHUB_RULE_WORKFLOW))).toBe(true);
    expect(actionsBuilds(encoded(GITHUB_RULE_WORKFLOW.replaceAll("\n", "\r\n")))).toBe(true);
    // The dispatch-only build workflow, an edited file and no file run nothing on a push: a Server builds it.
    expect(actionsBuilds(encoded(GITHUB_BUILD_WORKFLOW))).toBe(false);
    expect(actionsBuilds(encoded(`${GITHUB_RULE_WORKFLOW}# edited\n`))).toBe(false);
    expect(actionsBuilds(undefined)).toBe(false);
  });
});
