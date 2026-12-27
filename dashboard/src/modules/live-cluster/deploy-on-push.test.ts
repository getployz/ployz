import type { Machine } from "@ployz/sdk/browser";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { readBranchRules } from "./deploy-on-push";
import { Fleet } from "./live-cluster";

const NAMESPACE = "shop--production";
const MACHINES = ["a", "b", "c"];
const generation = (number: number, ended: boolean) => ({ templates: {}, rule: { signatures: [], body: JSON.stringify({
  rule: "r1", generation: number, issued_at: number, namespace: NAMESPACE, machines: MACHINES, ended, services: [{ name: "web" }],
  source: { repository_id: 42, repository: "acme/web", branch: "main", events: ["push"] },
}) } });
const [on, off] = [generation(1, false), generation(2, true)];

/** Three Servers, each answering with the rule it holds; `null` is one that is off, `Error` one that fails, and "none" one without the rule. */
const fleet = (...held: ReadonlyArray<typeof on | "none" | null | Error>) => new Fleet(held.map((rule, index) => ({
  id: MACHINES[index] ?? "", name: `web-${index + 1}`, region: null, problem: rule === null ? "It didn't answer." : null,
  machine: rule === null ? null : asTestDouble<Machine>()({ call: async () => { if (rule instanceof Error) throw rule; return { rules: rule === "none" ? [] : [rule] }; } }),
})), null);

describe("readBranchRules", () => {
  it.each([
    ["off once every Server holds the end", [off, off, off], { kind: "off" }],
    ["still on where a Server holds the rule before the end, whatever the others say", [off, on, off], { kind: "turning_off", on: ["web-2"], silent: [] }],
    ["unsure of a Server that is off or fails, never off", [off, null, new Error("no")], { kind: "turning_off", on: [], silent: ["web-2", "web-3"] }],
    ["unsure of a Server that answers without the rule, never off", [off, off, "none" as const], { kind: "turning_off", on: [], silent: ["web-3"] }],
    ["on until one Server answers with the end", [on, on, null], { kind: "on", on: ["web-1", "web-2"], silent: ["web-3"] }],
  ])("reads a branch as %s", async (_, held, state) => {
    expect(await readBranchRules(fleet(...held), NAMESPACE)).toMatchObject({ rules: [{ repository: "acme/web", branch: "main", state }] });
  });

  it("keeps a branch an earlier read found on when the Server that held it goes silent and the other never heard of it", async () => {
    const { rules } = await readBranchRules(fleet(on, "none", "none"), NAMESPACE);
    expect(await readBranchRules(fleet(null, "none", "none"), NAMESPACE, rules)).toMatchObject({ rules: [{ state: { kind: "on", on: [], silent: MACHINES.map((_, index) => `web-${index + 1}`) } }] });
  });

  it("waits on a Server the Fleet's list left out until the Servers themselves don't list it", async () => {
    const short = (listed: ReadonlyArray<string>) => new Fleet(fleet(off, off).servers.map((server) => ({ ...server, machine: asTestDouble<Machine>()({
      call: async (command: string) => command === "list_machines" ? { machines: listed.map((id) => ({ machine: { id, name: `named-${id}` } })) } : { rules: [off] },
    }) })), null);
    expect(await readBranchRules(short(MACHINES), NAMESPACE)).toMatchObject({ rules: [{ state: { kind: "turning_off", silent: ["named-c"] } }] });
    expect(await readBranchRules(short(["a", "b"]), NAMESPACE)).toMatchObject({ rules: [{ state: { kind: "off" } }] });
  });

  it("throws rather than read nothing as off when no Server answers", async () => {
    await expect(readBranchRules(fleet(null, new Error("no")), NAMESPACE)).rejects.toThrow("None of your servers answered.");
  });
});
