import { readFileSync } from "node:fs";
import { agentTools } from "@ployz/sdk";
import { describe, expect, it } from "vitest";

const snapshot = <T>(name: string): T =>
  JSON.parse(readFileSync(new URL(`../../../../core/crates/ployz-agent-tools/tests/snapshots/${name}`, import.meta.url), "utf8")) as T;

describe("agent steps over the Node SDK", () => {
  it("offers the catalog Rust snapshots", () => {
    expect(agentTools([])).toEqual(snapshot("agent_tools.json"));
  });
});
