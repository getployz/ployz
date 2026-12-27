import type { Machine } from "@ployz/sdk/browser";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { readBranchRules } from "./deploy-on-push";
import { Fleet } from "./live-cluster";

const NAMESPACE = "shop--production";
const MACHINES = ["a", "b", "c"];
const generation = (number: number, ended: boolean) => ({ templates: {}, rule: { signatures: [], body: JSON.stringify({
  rule: "r1", generation: number, namespace: NAMESPACE, machines: MACHINES, ended, services: [{ name: "web" }],
  source: { repository_id: 42, repository: "acme/web", branch: "main", events: ["push"] },
}) } });
const [on, off] = [generation(1, false), generation(2, true)];

/** Three Servers, each answering with the rule it holds; `null` is one that is off, and `Error` one that fails. */
const fleet = (...held: ReadonlyArray<typeof on | null | Error>) => new Fleet(held.map((rule, index) => ({
  id: MACHINES[index] ?? "", name: `web-${index + 1}`, region: null, problem: rule === null ? "It didn't answer." : null,
  machine: rule === null ? null : asTestDouble<Machine>()({ call: async () => { if (rule instanceof Error) throw rule; return { rules: [rule] }; } }),
})), null);

describe("readBranchRules", () => {
  it.each([
    ["off once every Server holds the end", [off, off, off], { ended: true, on: [], silent: [] }],
    ["still on where a Server holds the rule before the end, whatever the others say", [off, on, off], { ended: true, on: ["web-2"], silent: [] }],
    ["unsure of a Server that is off or fails, never off", [off, null, new Error("no")], { ended: true, on: [], silent: ["web-2", "web-3"] }],
    ["on until one Server answers with the end", [on, on, null], { ended: false, on: ["web-1", "web-2"], silent: ["web-3"] }],
  ])("reads a branch as %s", async (_, held, state) => {
    expect(await readBranchRules(fleet(...held), NAMESPACE)).toMatchObject({ rules: [{ repository: "acme/web", branch: "main", ...state }] });
  });

  it("throws rather than read nothing as off when no Server answers", async () => {
    await expect(readBranchRules(fleet(null, new Error("no")), NAMESPACE)).rejects.toThrow("None of your servers answered.");
  });
});
