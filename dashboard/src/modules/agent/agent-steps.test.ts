import { readFileSync } from "node:fs";
import { agentTools } from "@ployz/sdk";
import { describe, expect, it } from "vitest";

const snapshot = <T>(name: string): T =>
  JSON.parse(readFileSync(new URL(`../../../../core/crates/ployz-agent-tools/tests/snapshots/${name}`, import.meta.url), "utf8")) as T;

const docsPagesListed = /(?<=Pages: ).*(?=\.$)/s;

const withoutDocsPages = (catalog: ReturnType<typeof agentTools>) => ({
  ...catalog,
  tools: catalog.tools.map((tool) => ({ ...tool, description: tool.description.replace(docsPagesListed, "<every docs/user page>") })),
});

describe("agent steps over the Node SDK", () => {
  it("offers the catalog Rust snapshots", () => {
    expect(withoutDocsPages(agentTools([]))).toEqual(snapshot("agent_tools.json"));
  });
});
