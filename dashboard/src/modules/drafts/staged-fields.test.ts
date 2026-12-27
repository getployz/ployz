import type { ContainerResources, PatchEdit } from "@ployz/sdk";
import { expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { stagedOver } from "./staged-fields";

it("stages a field over the value its maker saw, and never over one they didn't", () => {
  const cpu = (nanos: number | null) => asTestDouble<ContainerResources>()({ cpu_nanos: nanos, memory_bytes: null });
  const limit = (from: number | null, to: number | null): PatchEdit => ({ resources: { from: cpu(from), to: cpu(to) } });
  const mood = (from: string | null, to: string): PatchEdit => ({ var: { key: "MOOD", from, to } });
  // A database hands the same limits back with their keys in another order.
  const reordered: PatchEdit = { resources: { from: cpu(null), to: asTestDouble<ContainerResources>()({ memory_bytes: null, cpu_nanos: 1 }) } };
  const cases: Array<[string, PatchEdit, PatchEdit[], PatchEdit[], PatchEdit | null]> = [
    ["nothing was staged", limit(null, 2), [], [], limit(null, 2)],
    ["the staged value they saw", limit(null, 2), [limit(null, 1)], [reordered], limit(null, 2)],
    ["it went live since they looked", limit(null, 2), [limit(null, 1)], [], limit(1, 2)],
    ["a variable that went live since", mood("a", "c"), [mood("a", "b")], [], mood("b", "c")],
    ["another field staged elsewhere", limit(null, 2), [], [mood(null, "b")], limit(null, 2)],
    ["the same field staged elsewhere", limit(null, 2), [], [limit(null, 1)], null],
    ["staged again elsewhere", limit(null, 2), [limit(null, 1)], [limit(null, 3)], null],
  ];
  for (const [why, edit, shown, latest, staged] of cases) expect(stagedOver(edit, shown, latest), why).toEqual(staged);
});
