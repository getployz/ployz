import type { MachineId } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import { checkResize, type CopyHolder, holdersOf, type ResizeAsk, type ResizeVerdict } from "#/modules/volume-placement/resize-check";
import { member } from "#/modules/volume-run/volume-run.test-fixture";

const GB = 1_000_000_000;
const SIZE = ["ployz.volume.size.set.v1"];
const holder = (name: string, role: CopyHolder["role"], options: Partial<CopyHolder> = {}): CopyHolder =>
  ({ id: name.padEnd(32, "0") as MachineId, name, role, capabilities: SIZE, ...options });
const ask = (requested: number, options: Partial<ResizeAsk> = {}): ResizeAsk =>
  ({ volume: "data", recorded: 10 * GB, working: 10 * GB, requested, holders: [holder("fsn-1", "primary"), holder("fsn-2", "mirror")], ...options });

describe("checkResize", () => {
  it.each<[string, ResizeAsk, ResizeVerdict]>([
    ["a smaller size is refused, as the Store refuses it", ask(5 * GB), { kind: "refused", message: "data is deployed at 10 GB; this panel can't shrink it. Use ployz volume set data --size 5." }],
    ["the held size is settled", ask(10 * GB), { kind: "settled" }],
    ["the held size over a restored smaller revision stages it back", ask(10 * GB, { working: 4 * GB }), { kind: "restage" }],
    ["a larger size grows the primary and its mirrors", ask(20 * GB), { kind: "grow", from: 10 * GB, to: 20 * GB, copies: [{ name: "fsn-1", role: "primary" }, { name: "fsn-2", role: "mirror" }] }],
    ["before the Servers answer, a larger size grows without naming them", ask(20 * GB, { holders: null }), { kind: "grow", from: 10 * GB, to: 20 * GB, copies: null }],
    [
      "every holder without the verb is named, an old copy and a record listing nothing included",
      ask(20 * GB, { holders: [holder("fsn-1", "primary", { capabilities: [] }), holder("fsn-2", "mirror"), holder("fsn-3", "old_copy", { capabilities: ["ployz.volume.copy.set.v1"] })] }),
      { kind: "refused", message: "Growing needs a newer Ployz on fsn-1, fsn-3." },
    ],
    [
      "a holder Cloud has no record of can't be checked",
      ask(20 * GB, { holders: [holder("fsn-1", "primary", { capabilities: null }), holder("fsn-2", "mirror")] }),
      { kind: "refused", message: "fsn-1 isn't reporting to Cloud, so growing can't check it." },
    ],
    [
      "copies with no primary have no deployed size to grow, as the run refuses",
      ask(20 * GB, { holders: [holder("fsn-2", "mirror"), holder("fsn-3", "old_copy")] }),
      { kind: "refused", message: "No server answers with data's primary copy, so it can't grow now." },
    ],
    [
      "no copy anywhere has no deployed size to grow",
      ask(20 * GB, { holders: [] }),
      { kind: "refused", message: "No server answers with data's primary copy, so it can't grow now." },
    ],
    [
      "every copy is named, primary first, then mirrors and old copies",
      ask(20 * GB, { holders: [holder("fsn-3", "old_copy"), holder("fsn-2", "mirror"), holder("fsn-1", "primary")] }),
      { kind: "grow", from: 10 * GB, to: 20 * GB, copies: [{ name: "fsn-1", role: "primary" }, { name: "fsn-2", role: "mirror" }, { name: "fsn-3", role: "old_copy" }] },
    ],
  ])("%s", (_, input, verdict) => {
    expect(checkResize(input)).toEqual(verdict);
  });
});

describe("holdersOf", () => {
  const record = (id: string, capabilities: readonly string[]) => ({ id: id.padEnd(32, "0"), capabilities }) as RuntimeMachineRecord;

  it("reads each copy's Server record, and none for a Server without one", () => {
    const members = [member("fsn-2", "mirror"), member("fsn-1", "writer"), member("fsn-3", "old"), member("fsn-4", "empty")];
    expect(holdersOf(members, [record("fsn-1", SIZE), record("fsn-2", [])])).toEqual([
      { id: "fsn-1".padEnd(32, "0"), name: "fsn-1", role: "primary", capabilities: SIZE },
      { id: "fsn-2".padEnd(32, "0"), name: "fsn-2", role: "mirror", capabilities: [] },
      { id: "fsn-3".padEnd(32, "0"), name: "fsn-3", role: "old_copy", capabilities: null },
    ]);
  });

  it("knows no holders until the Servers answer and their records are in", () => {
    expect(holdersOf(undefined, [])).toBeNull();
    expect(holdersOf([member("fsn-1", "writer")], null)).toBeNull();
  });
});
