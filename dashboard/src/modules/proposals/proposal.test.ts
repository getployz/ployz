import type { MachineId } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { stepLosses, stepTitle } from "./proposal";

const stop = { verb: "stop" as const, service: "web", only: null, namespace: "shop-prod-a1b2", runtime: "web" };
const start = { ...stop, verb: "start" as const };
const renamed = { ...stop, service: "web", runtime: "web-old" };

describe("stepTitle", () => {
  it("names the Server only when the step is held to one", () => {
    expect(stepTitle({ ...stop, only: { machine: "m1" as MachineId, name: "fra-1" } })).toContain("fra-1");
    expect(stepTitle(stop)).not.toContain("fra-1");
  });

  it("names a renamed Service both as the servers run it and as it is named now", () => {
    expect(stepTitle(renamed)).toContain("web-old");
    expect(stepTitle(renamed)).toContain("(web)");
  });
});

describe("stepLosses", () => {
  it("names what a stop or restart takes away, and nothing for a start", () => {
    expect(stepLosses(stop)).toMatchObject([{ name: "web" }]);
    expect(stepLosses({ ...stop, verb: "restart" })).toMatchObject([{ name: "web" }]);
    expect(stepLosses(renamed)[0]?.name).toContain("web-old");
    expect(stepLosses(start)).toEqual([]);
  });

  it("says a Save's losses land with the next Deploy, and an operation's when it runs", () => {
    const effect = { kind: "removes_service" as const, name: "web", node: "web", path: "services.web" };
    const save = { verb: "call" as const, call: { write: { command: "publish" as const, environment: { project: "shop", environment: "production" }, version: null } }, title: "Save shop/production", effects: [effect], digest: "1:abc" };
    const forget = { verb: "call" as const, call: { command: "x", input: null }, title: "Forget fra-1", effects: [effect], digest: "forget:abc" };
    expect(stepLosses(save)).toMatchObject([{ verb: "Next deploy removes service", name: "web" }]);
    expect(stepLosses(forget)).toMatchObject([{ verb: "Removes service", name: "web" }]);
  });
});
