import { describe, expect, it } from "vitest";
import { gitWants } from "./git-evidence.server";

describe("gitWants", () => {
  it("reads the repositories a template's Batch connects", () => {
    const batch = {
      command: "batch",
      environment: { environment: "staging" },
      commands: [
        { command: "create_service", id: "x", name: "web", image: null },
        {
          command: "edit",
          changes: [
            { op: "patch", path: "web", value: { repository: "acme/shop", branch: "dev", rootDir: "/apps/web" } },
            { op: "patch", path: "worker", value: { repository: "acme/shop" } },
            { op: "patch", path: "db", value: { replicas: 1 } },
          ],
        },
      ],
    };
    expect(gitWants(batch)).toEqual([
      { environment: { environment: "staging" }, service: "web", want: { repository: "acme/shop", branch: "dev", stored: true } },
      { environment: { environment: "staging" }, service: "worker", want: { repository: "acme/shop", branch: undefined, stored: true } },
    ]);
  });
});
