import type { ConfigCommand } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { gitWants } from "./git-evidence.server";

const staging = { project: null, environment: "staging" };

describe("gitWants", () => {
  it("reads the repositories a template's Batch connects", () => {
    const batch: ConfigCommand = {
      command: "batch",
      environment: staging,
      commands: [
        { command: "create_service", id: "x", environment: staging, name: "web" },
        {
          command: "edit",
          environment: staging,
          expect: null,
          changes: [
            { op: "patch", path: "web", value: { repository: "acme/shop", branch: "dev", rootDir: "/apps/web" } },
            { op: "patch", path: "worker", value: { repository: "acme/shop" } },
            { op: "patch", path: "db", value: { replicas: 1 } },
          ],
        },
      ],
    };
    expect(gitWants(batch)).toEqual([
      { environment: staging, service: "web", want: { repository: "acme/shop", branch: "dev", stored: true } },
      { environment: staging, service: "worker", want: { repository: "acme/shop", branch: undefined, stored: true } },
    ]);
  });
});
