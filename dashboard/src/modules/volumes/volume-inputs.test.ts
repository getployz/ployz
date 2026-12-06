import { describe, expect, it } from "vitest";
import { RunRestoreInput } from "#/modules/volumes/volume-inputs";
import { strictValidator } from "#/server/tanstack";

const restore = (approval: string) => strictValidator(RunRestoreInput)["~standard"].validate({
  organizationSlug: "acme",
  environment: { project: "shop", environment: "production" },
  volumeId: "vol-1",
  server: "0".repeat(32),
  guid: "7",
  approval,
});

describe("RunRestoreInput", () => {
  it("takes a signed step the browser sent", () => {
    expect(restore(JSON.stringify({ body: "{}", signatures: [], proposal: { body: "{}", signatures: [], assertions: [] } }))).toHaveProperty("value");
  });

  it.each([
    ["text that isn't JSON", "{not json"],
    ["JSON that isn't a signed step", JSON.stringify({ body: 1 })],
    ["a step whose proposal isn't one", JSON.stringify({ body: "{}", signatures: [], proposal: "x" })],
  ])("refuses %s before the restore runs", (_, approval) => {
    expect(restore(approval)).toHaveProperty("issues");
  });
});
