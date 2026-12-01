import { describe, expect, it } from "vitest";
import type { RuntimeContainerRow } from "#/modules/runtime/runtime.collection";
import { containerRow } from "#/test/runtime-rows-seed";

import { onIngressChange } from "./ingress-running";

const proxies = (...states: RuntimeContainerRow["runtime"][]) =>
  states.map((runtime, index) => containerRow(`ingress-${index}`, `m${index}`, "ployz-system/ingress", { runtime }));

function changes(seen: RuntimeContainerRow[][]): number {
  let count = 0;
  const watch = onIngressChange(() => count++);
  for (const containers of seen) watch(containers);
  return count;
}

describe("onIngressChange", () => {
  it.each([
    ["paused to exited", { state: "paused" }, { state: "exited", code: 0 }],
    ["restarting to exited", { state: "restarting" }, { state: "exited", code: 0 }],
    ["exited to paused", { state: "exited", code: 0 }, { state: "paused" }],
    ["exited to restarting", { state: "exited", code: 0 }, { state: "restarting" }],
    ["running to exited", { state: "running", health: "healthy" }, { state: "exited", code: 0 }],
  ] as const)("calls once when an Ingress Proxy goes %s", (_, from, to) => {
    expect(changes([proxies(from), proxies(to)])).toBe(1);
  });

  it.each([
    ["paused to restarting", { state: "paused" }, { state: "restarting" }],
    ["exited to dead", { state: "exited", code: 0 }, { state: "dead" }],
  ] as const)("stays quiet when an Ingress Proxy goes %s", (_, from, to) => {
    expect(changes([proxies(from), proxies(to)])).toBe(0);
  });

  it("stays quiet when another Service's containers change", () => {
    const web = (state: "running" | "exited") => containerRow("web-0", "m0", "shop-production/web", { runtime: { state } });
    expect(changes([[...proxies({ state: "running" }), web("running")], [...proxies({ state: "running" }), web("exited")]])).toBe(0);
  });
});
