import { readFileSync, writeFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { COMPILED_TOOLS } from "#/modules/agent/agent-tools";
import { manifest } from "#/modules/commands/commands.server";
import { COMMANDS } from "#/modules/commands/registry.server";

const FIXTURE = new URL("../../../../core/crates/ployz/tests/fixtures/published-manifest.json", import.meta.url);

describe("published command manifest", () => {
  it("matches the core fixture ployz is tested against, so a changed command cannot ship with a stale fixture", () => {
    const served = manifest();
    if (process.env["PLOYZ_WRITE_MANIFEST_FIXTURE"] === "1") writeFileSync(FIXTURE, `${JSON.stringify(served, null, 2)}\n`);
    const fixture: unknown = JSON.parse(readFileSync(FIXTURE, "utf8"));
    expect(served, "core's published-manifest.json is stale: run `pnpm manifest:fixture` in dashboard/ and commit it").toEqual(fixture);
  });

  it("gives every command its own name, never a compiled tool's, so neither shadows the other in ployz or the sidebar", () => {
    const names = COMMANDS.map((command) => command.name);
    expect(new Set(names).size).toBe(names.length);
    const compiled = new Set(COMPILED_TOOLS.map((tool) => tool.name));
    expect(names.filter((name) => compiled.has(name))).toEqual([]);
  });
});
