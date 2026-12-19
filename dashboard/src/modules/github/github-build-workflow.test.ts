import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { GITHUB_BUILDER_COMMIT, GITHUB_RULE_WORKFLOW } from "./github-build-workflow";

/** A file of this repository, read from disk: the dashboard never imports from `minter/` or `core/`. */
const repositoryFile = (path: string) => readFileSync(new URL(`../../../../${path}`, import.meta.url), "utf8");

const uses = (workflow: string) => [...workflow.matchAll(/^\s*(?:-\s+)?uses:\s*(\S+)\s*$/gm)].map((found) => found[1]);

describe("GitHub build workflows", () => {
  it("calls the reusable builder each Server checks a rule build ran", () => {
    expect(uses(GITHUB_RULE_WORKFLOW)).toEqual([`getployz/build/.github/workflows/build.yml@${GITHUB_BUILDER_COMMIT}`]);
    const pinned = /pub const BUILDER_SHA: &str = "([0-9a-f]{40})";/.exec(repositoryFile("core/crates/ployz-authority/src/authority/rule.rs"))?.[1];
    expect(GITHUB_BUILDER_COMMIT).toBe(pinned);
  });

  it("gives the run's GITHUB_TOKEN only contents: read and id-token: write", () => {
    const block = /^permissions:\n((?: {2}\S.*\n)+)/m.exec(GITHUB_RULE_WORKFLOW)?.[1];
    expect(block).toBe("  contents: read\n  id-token: write\n");
    expect(GITHUB_RULE_WORKFLOW.match(/permissions:/g)).toHaveLength(1);
  });

  it("shows the rule template verbatim where the docs give it", () => {
    expect(repositoryFile("docs/user/deploy/github.md")).toContain(`\`\`\`yaml\n${GITHUB_RULE_WORKFLOW}\`\`\``);
  });

});
