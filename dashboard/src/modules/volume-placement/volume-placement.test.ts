import { describe, expect, it } from "vitest";
import type { MachineId } from "@ployz/sdk";
import type { ChangeGroup } from "#/modules/config-store/store-deployments";
import { volumeLoss } from "#/modules/config-store/store-volumes";
import type { Member, VolumeRunView } from "#/modules/volume-run/volume-run";
import { COPIES, member } from "#/modules/volume-run/volume-run.test-fixture";
import { planFromCopies } from "#/modules/volume-run/plan";
import {
  appliedMirrors,
  detachedCopies,
  nextPlacementStep,
  observePlacement,
  placementChanges,
  serversAnswer,
  mirroredVolumes,
  oldCopies,
  mirrorResourceId,
  parseMirrorResourceId,
  placementLosses,
  lossByVolume,
  type PlacementLost,
  stagedOffServer,
  storageStep,
  targetPlacement,
  changeKey,
  dropChange,
  undoPlacement,
  type PlacementRow,
} from "./volume-placement";
import { lossVersion, mergeRestoreGroups, placementGroup, placementLoss, volumeLossItems } from "./volume-placement.review";

const volume = { id: "v1", name: "pg-data" };
const id = (server: string) => server.padEnd(32, "0") as MachineId;
const row = (mirrors: string[] | null, staged: { primary: string; mirrors?: string[]; deletes?: string[] } | null = null): PlacementRow => ({
  volumeId: "v1",
  environmentId: "e1",
  mirrors: mirrors === null ? null : mirrors.map(id),
  staged: staged === null ? null : { primary: id(staged.primary), mirrors: (staged.mirrors ?? []).map((name) => id(name)), deletes: (staged.deletes ?? []).map((name) => id(name)) },
  unreached: false,
  deploymentId: null,
});
const pooled = (server: string) => member(server, "empty");
const at = new Date(2026, 9, 10, 10, 36);
const mirrorAsOf = (server: string, when: Date): Member => {
  const base = member(server, "mirror");
  if (!base.answered || base.view.copy === null) throw new Error("fixture");
  return { ...base, view: { ...base.view, copy: { ...COPIES.mirror, newest: { name: "s", guid: "12", created_unix_seconds: when.getTime() / 1000 } } } };
};
const changes = (members: Member[], placement: PlacementRow | null) => placementChanges(volume, members, placement);
const review = (members: Member[], placement: PlacementRow | null) => placementGroup(volume, changes(members, placement), at).rows
  .map(({ kind, name, currentValue, newValue, detail, loss }) => ({ kind, name, currentValue, newValue, detail, loss }));
const primaryMove = (from: string, to: string, loss?: string) =>
  ({ kind: "update", name: "Primary", currentValue: from, newValue: to, detail: undefined, loss });
const firstRun = (members: Member[], placement: PlacementRow | null) => nextPlacementStep(changes(members, placement), [])?.run;

describe("observePlacement", () => {
  const primary = (members: Member[]) => observePlacement(members).primary?.name ?? null;

  it("takes the writable root with the highest epoch as primary", () => {
    expect(primary([member("web-1", "writer", { epoch: 3 }), member("web-2", "writer", { epoch: 8 })])).toBe("web-2");
    expect(primary([member("web-2", "writer", { epoch: 8 }), member("web-1", "writer", { epoch: 3 })])).toBe("web-2");
  });

  it("takes a writable root over a read-only one at any epoch", () => {
    expect(primary([member("web-1", "cut", { epoch: 9 }), member("web-2", "writer", { epoch: 2 })])).toBe("web-2");
  });

  it("has no primary when only slots answer", () => {
    expect(primary([member("web-1", "mirror"), member("web-2", "behind")])).toBeNull();
  });

  it("names the holder only on a Server's own report, and none while two Servers claim it", () => {
    const holder = (members: Member[]) => observePlacement(members).holder?.name ?? null;
    expect(holder([member("web-1", "lastWriter"), mirrorAsOf("web-2", at), member("web-3", "unanswered")])).toBe("web-1");
    expect(holder([member("web-1", "unanswered"), mirrorAsOf("web-2", at), member("web-3", "unanswered")])).toBeNull();
    expect(holder([member("web-1", "lastWriter"), member("web-3", "writer", { epoch: 2 })])).toBeNull();
    expect(targetPlacement(observePlacement([member("web-1", "lastWriter"), member("web-3", "writer", { epoch: 2 })]), null)).toBeNull();
  });
});

describe("serversAnswer", () => {
  const { machine } = member("web-2", "unanswered");

  it("holds while every Server answers, one that lacks copies included", () => {
    expect(serversAnswer([member("web-1", "writer"), member("web-2", "mirror")])).toBe(true);
    expect(serversAnswer([member("web-1", "writer"), { machine, answered: false, lack: "Volume copies need a newer Ployz on web-2." }])).toBe(true);
  });

  it("fails while a Server is silent or its report hasn't arrived, since a Deploy plans from neither", () => {
    expect(serversAnswer([member("web-1", "writer"), member("web-2", "unanswered")])).toBe(false);
    expect(serversAnswer([member("web-1", "writer"), { machine, answered: false, incomplete: true }])).toBe(false);
  });
});

describe("placementChanges", () => {
  it("never stages a mirror on a silent Server the row doesn't record", () => {
    const members = [member("web-1", "writer"), member("web-2", "unanswered")];
    expect(appliedMirrors(observePlacement(members), null)).toEqual([]);
    expect(targetPlacement(observePlacement(members), null)).toEqual({ primary: id("web-1"), mirrors: [], deletes: [] });
    expect(changes(members, row([], { primary: "web-1" }))).toEqual([]);
  });

  it("is empty when nothing is staged", () => {
    expect(changes([member("web-1", "writer"), member("web-2", "mirror")], row(["web-2"]))).toEqual([]);
  });

  it("plans no move for a silent staged primary whose last report holds the Volume, even while another Server's report is on its way", () => {
    const unlisted: Member = { machine: { id: id("web-1"), name: id("web-1") }, answered: false, incomplete: true };
    const members = [mirrorAsOf("web-2", new Date()), member("web-3", "lastWriter"), pooled("web-4"), unlisted];
    expect(changes(members, row(["web-2"], { primary: "web-3", mirrors: ["web-2", "web-4"] })).map((change) => change.kind)).toEqual(["add_mirror"]);
  });

  it("keeps a staged move while no Server's report says it holds the Volume, so no Deploy settles it as done", () => {
    const members = [member("web-1", "unanswered"), mirrorAsOf("web-2", at), member("web-3", "unanswered")];
    expect(changes(members, row(["web-2"], { primary: "web-3", mirrors: ["web-2"] })).map((change) => change.kind)).toEqual(["move"]);
  });

  it("plans nothing for a mirror on a Server that left the cluster", () => {
    expect(changes([member("web-1", "writer")], row(["web-2"], { primary: "web-1" }))).toEqual([]);
  });

  it("plans nothing for a staged mirror on a Server that left the cluster", () => {
    expect(changes([member("web-1", "writer")], row(["web-2"], { primary: "web-1", mirrors: ["web-2"] }))).toEqual([]);
  });

  it("makes a move one change, even when it consumes the mirror it promotes", () => {
    const members = [member("web-1", "writer"), member("web-2", "mirror"), pooled("web-3")];
    const staged = changes(members, row(["web-2"], { primary: "web-2" }));
    expect(staged.map((change) => change.kind)).toEqual(["move"]);
    expect(review(members, row(["web-2"], { primary: "web-2" }))).toEqual([primaryMove("web-1", "web-2")]);
  });

  it("keeps a move to the mirror as the same move once the target writes, never as removing that mirror", () => {
    const members = [member("web-1", "old"), member("web-2", "writer", { epoch: 2 })];
    expect(changes(members, row(["web-2"], { primary: "web-2" })).map((change) => change.kind)).toEqual(["move"]);
    expect(review(members, row(["web-2"], { primary: "web-2" }))).toEqual([primaryMove("web-1", "web-2")]);
  });

  it("copies first when the target holds nothing, and leaves the mirror list alone", () => {
    const members = [member("web-1", "writer"), pooled("web-3")];
    expect(review(members, row([], { primary: "web-3" }))).toEqual([primaryMove("web-1", "web-3")]);
    expect(firstRun(members, row([], { primary: "web-3" }))).toEqual({ kind: "move", args: { to: "web-3", machine: id("web-3") } });
  });

  it.each([
    ["is silent", [member("web-1", "lastWriter"), mirrorAsOf("web-2", at)]],
    ["was forgotten", [mirrorAsOf("web-2", at)]],
  ])("never promotes the mirror in place of a primary that %s: the Deploy's run is a move the planner refuses", (_, members) => {
    const staged = row(["web-2"], { primary: "web-2" });
    const run = firstRun(members, staged);
    expect(run).toEqual({ kind: "move", args: { to: "web-2", machine: id("web-2") } });
    if (run?.kind !== "move") throw new Error("expected a move");
    expect(planFromCopies({ ...run, volumeName: volume.name, orphan: false }, members).ok).toBe(false);
    expect(placementLosses(changes(members, staged), members)).toEqual([]);
  });

  it("treats a copy its Server records as an old copy as detached, whatever the dashboard lists", () => {
    expect(detachedCopies(observePlacement([member("web-2", "writer"), member("web-1", "old")])).map((copy) => copy.server.name)).toEqual(["web-1"]);
    expect(detachedCopies(observePlacement([member("web-2", "writer"), member("web-1", "mirror")]))).toEqual([]);
  });

  it("deletes a detached copy before adding a mirror, and the review says so", () => {
    const members = [member("web-2", "writer"), member("web-1", "old"), pooled("web-3")];
    const placement = row([], { primary: "web-2", mirrors: ["web-3"] });
    expect(review(members, placement)).toEqual([{ kind: "add", name: "Mirror", currentValue: "", newValue: "web-3", detail: "Deletes pg-data-old first" }]);
    expect(firstRun(members, placement)).toEqual({ kind: "delete_mirror", args: { slot: "web-1", confirmed_name: null, machine: id("web-1"), role: "old_copy" } });
  });

  it("adopts a detached copy as the mirror on its own Server without deleting it", () => {
    const members = [member("web-2", "writer"), member("web-1", "old")];
    expect(firstRun(members, row([], { primary: "web-2", mirrors: ["web-1"] }))).toEqual({ kind: "mirror", args: { to: "web-1" } });
  });

  it("deletes a staged detached copy and nothing else", () => {
    const members = [member("web-2", "writer"), member("web-1", "old")];
    expect(review(members, row([], { primary: "web-2", deletes: ["web-1"] }))).toEqual([
      { kind: "remove", name: "Detached copy", currentValue: "web-1", newValue: "" },
    ]);
  });

  it("removes a mirror the user took off the list", () => {
    const members = [member("web-1", "writer"), member("web-2", "mirror")];
    expect(review(members, row(["web-2"], { primary: "web-1" }))).toEqual([{ kind: "remove", name: "Mirror", currentValue: "web-2", newValue: "" }]);
  });

  it("counts a mirror its answering Server no longer holds as removed, and still removes one on a silent Server", () => {
    expect(changes([member("web-1", "writer"), pooled("web-2")], row(["web-2"], { primary: "web-1" }))).toEqual([]);
    expect(firstRun([member("web-1", "writer"), member("web-2", "unanswered")], row(["web-2"], { primary: "web-1" }))).toEqual(
      { kind: "delete_mirror", args: { slot: "web-2", confirmed_name: null, machine: id("web-2"), role: "mirror" } },
    );
  });

  it("runs deletions that free the copy slot before a move, and a move before a new mirror", () => {
    const members = [member("web-1", "writer"), member("web-2", "mirror"), pooled("web-3")];
    expect(firstRun(members, row(["web-2"], { primary: "web-2", mirrors: ["web-3"] }))).toEqual({ kind: "move", args: { to: "web-2", machine: id("web-2") } });
    expect(firstRun(members, row(["web-2"], { primary: "web-3" }))).toEqual(
      { kind: "delete_mirror", args: { slot: "web-2", confirmed_name: null, machine: id("web-2"), role: "mirror" } },
    );
  });
});

describe("a slot's role, as its Machine records it", () => {
  it("reads a CLI mirror on a restored Volume as a Mirror", () => {
    const members = [member("web-1", "writer"), member("web-2", "mirror")];
    expect(appliedMirrors(observePlacement(members), row([]))).toEqual([id("web-2")]);
    expect(oldCopies(observePlacement(members), row([]))).toEqual([]);
  });

  it("still reads the old primary a move left as an Old copy", () => {
    const members = [member("web-2", "writer"), member("web-1", "old")];
    expect(appliedMirrors(observePlacement(members), null)).toEqual([]);
    expect(oldCopies(observePlacement(members), null).map(({ server }) => server.name)).toEqual(["web-1"]);
  });
});

describe("undoPlacement", () => {
  const undo = (members: Member[], placement: PlacementRow, kind: string) => {
    const change = changes(members, placement).find((one) => one.kind === kind);
    if (change === undefined) throw new Error(`no ${kind}`);
    return undoPlacement(volume, members, placement, change);
  };

  it("drops one change and keeps the rest staged", () => {
    const members = [member("web-1", "writer"), member("web-2", "mirror"), pooled("web-3")];
    const placement = row(["web-2"], { primary: "web-3" });
    expect(undo(members, placement, "move")).toEqual({ primary: id("web-1"), mirrors: [], deletes: [] });
    expect(undo(members, placement, "remove_mirror")).toEqual({ primary: id("web-3"), mirrors: [id("web-2")], deletes: [] });
  });

  it("gives a promoted mirror back to the mirrors", () => {
    const members = [member("web-1", "writer"), member("web-2", "mirror"), pooled("web-3")];
    const placement = row(["web-2"], { primary: "web-2", mirrors: ["web-3"] });
    expect(undo(members, placement, "move")).toEqual({ primary: id("web-1"), mirrors: [id("web-3"), id("web-2")], deletes: [] });
  });

  it("is null when the change was the only one, so Undo discards", () => {
    const members = [member("web-1", "writer"), pooled("web-3")];
    expect(undo(members, row([], { primary: "web-3" }), "move")).toBeNull();
    expect(undo([member("web-2", "writer"), member("web-1", "old")], row([], { primary: "web-2", deletes: ["web-1"] }), "delete_copy")).toBeNull();
  });
});

describe("dropChange", () => {
  const drop = (members: Member[], placement: PlacementRow, kind: string) => {
    const change = changes(members, placement).find((one) => one.kind === kind);
    if (change === undefined) throw new Error(`no ${kind}`);
    return dropChange(volume, members, placement, changeKey(change));
  };

  it("drops the change that failed and keeps its siblings", () => {
    const members = [member("web-1", "writer"), member("web-2", "mirror"), member("web-3", "old")];
    const placement = row(["web-2"], { primary: "web-2", deletes: ["web-3"] });
    expect(drop(members, placement, "delete_copy")).toEqual({ primary: id("web-2"), mirrors: [], deletes: [] });
    expect(drop(members, placement, "move")).toEqual({ primary: id("web-1"), mirrors: [id("web-2")], deletes: [id("web-3")] });
  });

  describe("a change the Servers no longer show, since it landed despite the failure", () => {
    const landed = { kind: "delete_copy", server: id("web-3") } as const;
    const members = [member("web-1", "writer"), member("web-2", "mirror"), pooled("web-3"), pooled("web-4")];

    it("drops the row when the landed delete was all it had staged", () => {
      expect(dropChange(volume, members, row(["web-2"], { primary: "web-1", mirrors: ["web-2"], deletes: ["web-3"] }), landed)).toBeNull();
    });

    it("drops the landed delete and keeps the rest staged", () => {
      expect(dropChange(volume, members, row(["web-2"], { primary: "web-1", mirrors: ["web-2", "web-4"], deletes: ["web-3"] }), landed))
        .toEqual({ primary: id("web-1"), mirrors: [id("web-2"), id("web-4")], deletes: [] });
      expect(dropChange(volume, members, row(["web-2"], { primary: "web-2", deletes: ["web-3"] }), landed))
        .toEqual({ primary: id("web-2"), mirrors: [], deletes: [] });
    });
  });

  it("keeps a move that failed after the hand-over, since the next Deploy must finish it", () => {
    const members = [member("web-1", "old"), member("web-2", "writer", { epoch: 2 })];
    const placement = row(["web-2"], { primary: "web-2" });
    expect(drop(members, placement, "move")).toEqual(placement.staged);
  });

  it("drops only the failed move when the primary isn't answering, returning its siblings to the silent primary", () => {
    const members = [member("web-1", "lastWriter"), member("web-2", "mirror"), pooled("web-3")];
    const dropped = drop(members, row(["web-2"], { primary: "web-2", mirrors: ["web-3"] }), "move");
    expect(dropped).toEqual({ primary: id("web-1"), mirrors: [id("web-3"), id("web-2")], deletes: [] });
    expect(changes(members, { ...row(["web-2"]), staged: dropped }).map(changeKey)).toEqual([{ kind: "add_mirror", server: id("web-3") }]);
  });

  it("drops a failed move back to the silent Server it left when two Servers are silent, and plans no move from it", () => {
    const placement = row(["web-2", "web-4"], { primary: "web-2", mirrors: ["web-4"] });
    const planned = changes([member("web-1", "writer"), member("web-2", "mirror"), member("web-4", "mirror")], placement).find((one) => one.kind === "move");
    if (planned === undefined) throw new Error("no move");
    const silent = [member("web-4", "unanswered"), member("web-1", "lastWriter"), member("web-2", "mirror")];
    const corrected = { primary: id("web-1"), mirrors: [id("web-4"), id("web-2")], deletes: [] };
    expect(changes(silent, { ...placement, staged: corrected })).toEqual([]);
    expect(dropChange(volume, silent, placement, changeKey(planned))).toBeNull();
  });

  it("drops the row when the primary isn't answering, so nothing moves to a Server that may be gone", () => {
    const members = [member("web-1", "lastWriter"), member("web-2", "mirror")];
    expect(drop(members, row(["web-2"], { primary: "web-2" }), "move")).toBeNull();
  });
});

describe("nextPlacementStep", () => {
  const next = (members: Member[], placement: PlacementRow) => nextPlacementStep(changes(members, placement), placement.mirrors ?? []);

  it("drops the promoted mirror once the move ends, and leaves the old primary detached", () => {
    const members = [member("web-1", "writer"), member("web-2", "mirror")];
    expect(next(members, row(["web-2"], { primary: "web-2" }))).toEqual({ run: { kind: "move", args: { to: "web-2", machine: id("web-2") } }, mirrors: [], change: { kind: "move", server: id("web-2"), from: id("web-1") } });
  });

  it("keeps the mirrors while a change still has runs after this one", () => {
    const members = [member("web-2", "writer"), member("web-1", "old"), pooled("web-3")];
    expect(next(members, row([], { primary: "web-2", mirrors: ["web-3"] }))).toEqual({
      run: { kind: "delete_mirror", args: { slot: "web-1", confirmed_name: null, machine: id("web-1"), role: "old_copy" } },
      mirrors: [],
      change: { kind: "add_mirror", server: id("web-3") },
    });
    const deleted = [member("web-2", "writer"), pooled("web-1"), pooled("web-3")];
    expect(next(deleted, row([], { primary: "web-2", mirrors: ["web-3"] }))).toEqual({ run: { kind: "mirror", args: { to: "web-3" } }, mirrors: [id("web-3")], change: { kind: "add_mirror", server: id("web-3") } });
  });

  it("is null once the Servers hold what was staged", () => {
    expect(next([member("web-2", "writer"), member("web-3", "mirror")], row(["web-3"], { primary: "web-2", mirrors: ["web-3"] }))).toBeNull();
  });
});

describe("storageStep", () => {
  const run = (volumeId: string, message: string | null): VolumeRunView => ({
    id: "r1", volume_id: volumeId, volume_name: "pg-data", kind: "move", args: { to: "web-2" }, orphan: false, state: "running",
    epoch: null, message, created_at: "", updated_at: "", finished_at: null,
  });
  const taken = { ...row([]), deploymentId: "dep-1" };

  it("words a restore's run, which runs on the Volume it copies from", () => {
    const restoring = { ...row(null), volumeId: "v2", deploymentId: "dep-1", staged: {
      primary: id("web-1"), mirrors: [], deletes: [],
      seed: { sourceVolumeId: "v1", sourceName: "pg-data", dockerVolume: "pg-copy", point: { guid: "11", name: "ployz-1", at: 1 } },
    } };
    const seeding: VolumeRunView = { ...run("v1", null), kind: "seed", args: { into: { volumeId: "v2", dockerVolume: "pg-copy", name: "pg-copy" }, guid: "11", name: "ployz-1" } };
    expect(storageStep("dep-1", [restoring], [seeding])).toBe("pg-data · Restoring into pg-copy");
  });

  it("ignores runs on Volumes another Deploy, or no Deploy, took", () => {
    expect(storageStep("dep-2", [taken], [run("v1", null)])).toBeNull();
    expect(storageStep("dep-1", [taken], [run("v9", null)])).toBeNull();
  });
});

describe("stagedOffServer", () => {
  const copy = (server: string, volumeId: string, role: "writer" | "slot") =>
    ({ machineId: id(server), name: `shop-production_vol-${volumeId}`, role, slotRole: role === "slot" ? "mirror" as const : null, boundBytes: null });

  it("counts staged moves of primaries on the Server, and nothing staged elsewhere", () => {
    const rows = [
      { ...row([], { primary: "web-2" }), volumeId: "v1" },
      { ...row([], { primary: "web-1" }), volumeId: "v2" },
      { ...row([], { primary: "web-3" }), volumeId: "v3" },
      { ...row([]), volumeId: "v4" },
    ];
    const copies = [copy("web-1", "v1", "writer"), copy("web-1", "v2", "writer"), copy("web-2", "v3", "writer"), copy("web-1", "v3", "slot"), copy("web-1", "v4", "writer")];
    expect(stagedOffServer(id("web-1"), rows, copies)).toBe(1);
  });
});

describe("mirrorResourceId", () => {
  it("addresses a mirror by its Volume and Server, and reads back only a mirror's address", () => {
    const server = id("ab2");
    expect(parseMirrorResourceId(mirrorResourceId("v1", server))).toEqual({ volumeId: "v1", server });
    expect(parseMirrorResourceId("79997413-396c-471e-a1ad-e89164cf4e9c")).toBeNull();
    expect(parseMirrorResourceId("v1~")).toBeNull();
    expect(parseMirrorResourceId(`~${server}`)).toBeNull();
    expect(parseMirrorResourceId("v1~web-2")).toBeNull();
  });
});

describe("mirroredVolumes", () => {
  const placement = (volumeId: string, mirrors: string[] | null, staged: boolean, environmentId = "e1"): PlacementRow =>
    ({ ...row(mirrors, staged ? { primary: "web-1" } : null), volumeId, environmentId });

  it("asks the Servers only about Volumes here that have, or will have, a mirror", () => {
    const rows = [placement("listed", ["web-2"], false), placement("staged", [], true), placement("bare", [], false), placement("elsewhere", ["web-2"], false, "e2")];
    const copies = [
      { machineId: "web-2", name: "ns_vol-listed", role: "slot" as const, slotRole: "mirror" as const, boundBytes: null },
      { machineId: "web-2", name: "ns_vol-cli-made", role: "slot" as const, slotRole: "mirror" as const, boundBytes: null },
      { machineId: "web-2", name: "ns_vol-moved", role: "slot" as const, slotRole: "old_copy" as const, boundBytes: null },
      { machineId: "web-1", name: "ns_vol-none", role: "writer" as const, slotRole: null, boundBytes: null },
    ];
    expect(mirroredVolumes(["listed", "staged", "bare", "elsewhere", "cli-made", "moved", "none"], rows, "e1", copies))
      .toEqual(["listed", "staged", "cli-made"]);
  });
});

describe("changeSteps", () => {
  const minutesAfter = (minutes: number) => new Date(at.getTime() + minutes * 60_000);
  const stepsOf = (members: Member[], placement: PlacementRow | null, now = at) =>
    placementGroup(volume, changes(members, placement), now).rows.map((line) => line.steps);

  it("catches up first only when the mirror is more than 60 minutes behind", () => {
    const members = [member("web-1", "writer"), mirrorAsOf("web-2", at)];
    const promote = row(["web-2"], { primary: "web-2" });
    expect(stepsOf(members, promote, minutesAfter(60))).toEqual([["Stop", "Final sync", "Start"]]);
    expect(stepsOf(members, promote, minutesAfter(61))).toEqual([["Catch up", "Stop", "Final sync", "Start"]]);
  });

  it("seeds a Server that holds nothing before the hand-over", () => {
    expect(stepsOf([member("web-1", "writer"), pooled("web-3")], row([], { primary: "web-3" }))).toEqual([["Seed", "Stop", "Final sync", "Start"]]);
  });

  it("seeds an added mirror, deleting the detached copy it replaces first", () => {
    const members = [member("web-2", "writer"), member("web-1", "old"), pooled("web-3")];
    expect(stepsOf(members, row([], { primary: "web-2", mirrors: ["web-3"] }))).toEqual([["Delete", "Seed"]]);
  });

  it("deletes a removed mirror and a deleted copy", () => {
    const members = [member("web-1", "writer"), member("web-2", "mirror")];
    expect(stepsOf(members, row(["web-2"], { primary: "web-1" }))).toEqual([["Delete"]]);
    expect(stepsOf(members, row([], { primary: "web-1", deletes: ["web-2"] }))).toEqual([["Delete"]]);
  });
});

describe("placementLoss", () => {
  const lossOf = (members: Member[], placement: PlacementRow) => {
    const { version: _, ...loss } = placementLoss(placementLosses(changes(members, placement), members));
    return loss;
  };
  const versionOf = (members: Member[], placement: PlacementRow) => placementLoss(placementLosses(changes(members, placement), members)).version("v1");

  it("binds a Deploy's confirm to each copy it deletes as its Server reported it", () => {
    const placement = row([], { primary: "web-1" });
    const confirmed = versionOf([member("web-1", "writer"), member("web-2", "mirror")], placement);
    expect(versionOf([member("web-1", "writer"), member("web-2", "mirror")], placement)).toBe(confirmed);
    expect(versionOf([member("web-1", "writer"), member("web-2", "mirror", { slot: "2" })], placement)).not.toBe(confirmed);
    expect(versionOf([member("web-1", "writer"), member("web-2", "behind")], placement)).not.toBe(confirmed);
    expect(versionOf([member("web-1", "writer"), member("web-2", "writtenHere")], placement)).not.toBe(confirmed);
  });

  it("names each copy a Deploy deletes and the Volume to accept, and asks nothing of a move that keeps every copy", () => {
    const members = [member("web-1", "writer"), member("web-2", "mirror")];
    expect(lossOf(members, row(["web-2"], { primary: "web-1" })))
      .toEqual({ items: [{ kind: "volume", name: "pg-data", detail: "web-2" }], losesWrites: false, accept: ["pg-data"] });
    expect(lossOf(members, row(["web-2"], { primary: "web-2" }))).toEqual({ items: [], losesWrites: false, accept: [] });
  });

  it("says a restore from a restore point drops the source's writes after it", () => {
    const seeded: PlacementRow = {
      ...row([], { primary: "web-1" }),
      staged: { primary: id("web-1"), mirrors: [], deletes: [], seed: {
        sourceVolumeId: "src", sourceName: "data", dockerVolume: "ns_vol-v1", point: { guid: "11", name: "ployz-1", at: at.getTime() / 1000 },
      } },
    };
    expect(lossOf([], seeded)).toEqual({ items: [{ kind: "volume", name: "data", detail: undefined, lostAfter: at }], losesWrites: true, accept: ["data"] });
  });
});

describe("lossByVolume", () => {
  it("tells a Deploy's refusal which Volume a restore drops writes of, and which only loses copies", () => {
    const seeded: PlacementRow = {
      ...row([], { primary: "web-1" }),
      staged: { primary: id("web-1"), mirrors: [], deletes: [], seed: {
        sourceVolumeId: "src", sourceName: "data", dockerVolume: "ns_vol-v1", point: { guid: "11", name: "ployz-1", at: at.getTime() / 1000 },
      } },
    };
    const members = [member("web-1", "writer"), member("web-2", "mirror")];
    const lost = [...placementLosses(changes([], seeded), []), ...placementLosses(changes(members, row(["web-2"], { primary: "web-1" })), members)];
    expect(lossByVolume(lost)).toEqual([
      { name: "data", deletes: [], loss: "writes", after: at.getTime() / 1000 },
      { name: "pg-data", deletes: [{ machine_id: id("web-2"), slot: "1", newest: "11", written_here: false }], loss: "data" },
    ]);
  });

  it("words a refused restore's confirm as the local check does, with the changes it drops rather than the Server", () => {
    const seeded: PlacementRow = {
      ...row([], { primary: "web-1" }),
      staged: { primary: id("web-1"), mirrors: [], deletes: [], seed: {
        sourceVolumeId: "src", sourceName: "data", dockerVolume: "ns_vol-v1", point: { guid: "11", name: "ployz-1", at: at.getTime() / 1000 },
      } },
    };
    const members = [member("web-1", "writer"), member("web-2", "mirror")];
    const staged = [...changes([], seeded), ...changes(members, row(["web-2"], { primary: "web-1" }))];
    const lost = placementLosses(staged, members);
    const details = JSON.parse(JSON.stringify({ volumes: lossByVolume(lost), accept: ["data", "pg-data"], version: "9:1:0.1" }));
    const refused = volumeLoss({ code: "confirmation_required", details });
    expect(refused && volumeLossItems(refused.volumes, (machine) => machine.replace(/0+$/u, ""))).toEqual(placementLoss(lost).items);
  });
});

describe("two write losses on one Volume", () => {
  const data = { id: "src", name: "data" };
  const restore = (when: Date): PlacementLost => ({ volume: data, server: null, writes: true, after: when, copy: null });
  const failover = (when: Date | null): PlacementLost => ({ volume: data, server: { id: id("web-1"), name: "web-1" }, writes: true, after: when, copy: null });
  const later = new Date(at.getTime() + 3_600_000);
  const item = (lost: PlacementLost[]) => volumeLossItems(lossByVolume(lost), () => undefined)[0];

  it.each([["restore first", (a: PlacementLost, b: PlacementLost) => [a, b]], ["failover first", (a: PlacementLost, b: PlacementLost) => [b, a]]])(
    "words and binds the earlier cutoff, %s", (_, order) => {
      expect(lossByVolume(order(restore(later), failover(at)))).toMatchObject([{ loss: "writes", after: at.getTime() / 1000 }]);
      expect(item(order(restore(later), failover(at)))).toEqual(item(order(failover(at), restore(later))));
      const earlier = new Date(at.getTime() - 60_000);
      expect(lossVersion("v1", order(restore(later), failover(earlier)))).not.toBe(lossVersion("v1", order(restore(later), failover(at))));
    });

  it("names the Server losing a copy beside the writes it loses", () => {
    const named = (lost: PlacementLost[]) => volumeLossItems(lossByVolume(lost), (machine) => machine.replace(/0+$/u, ""))[0];
    expect(named([failover(at)])).toEqual({ kind: "volume", name: "data", detail: "web-1", lostAfter: at });
    expect(named([failover(null)])).toEqual({ kind: "volume", name: "data", detail: "web-1 · recent changes" });
  });

  it.each([["restore first", false], ["failover first", true]])("takes an unknown cutoff over a known one, %s", (_, flipped) => {
    const lost = [restore(at), failover(null)];
    expect(lossByVolume(flipped ? lost.reverse() : lost)).toEqual([{ name: "data", deletes: [{ machine_id: id("web-1") }], loss: "writes" }]);
  });
});

describe("restore into a new Volume", () => {
  const point = { guid: "11", name: "ployz-1", at: at.getTime() / 1000 };
  const seeded: PlacementRow = {
    ...row([], { primary: "web-1" }),
    staged: { primary: id("web-1"), mirrors: [], deletes: [], seed: { sourceVolumeId: "src", sourceName: "data", dockerVolume: "ns_vol-v1", point } },
  };

  it("copies the restore point on the source's primary until a root of the new Volume answers", () => {
    expect(nextPlacementStep(changes([], seeded), [])).toEqual({
      run: { kind: "seed", args: { into: { volumeId: "v1", dockerVolume: "ns_vol-v1", name: "pg-data" }, guid: "11", name: "ployz-1" } },
      mirrors: [],
      change: { kind: "seed", server: id("web-1") },
    });
    expect(changes([member("web-1", "writer")], seeded)).toEqual([]);
  });

  it("reviews as a created Volume that says what it leaves out, and has no inline undo", () => {
    const [change] = changes([], seeded);
    if (change === undefined) throw new Error("fixture");
    const group = placementGroup(volume, [change], at);
    expect(group.lifecycle).toBe("create");
    expect(group.rows).toMatchObject([{
      steps: ["Save current", "Stop", "Swap", "Start"],
      kind: "add", name: "From", currentValue: "", newValue: "data · 10:36",
      loss: "Changes after 10:36 are not in pg-data", detail: "Volume data, not database point-in-time.",
    }]);
    expect(undoPlacement(volume, [], seeded, change)).toBeNull();
  });

});

describe("mergeRestoreGroups", () => {
  const group = (owner: "store" | "placement", nodeId: string, lifecycle: "create" | "update", rows: number): ChangeGroup => ({
    owner, nodeType: "volume", nodeId, nodeName: nodeId, discardPath: nodeId, row: null, lifecycle, restarts: [], canDiscard: true,
    changeCount: rows,
    rows: Array.from({ length: rows }, (_, index) => ({
      changeKey: `${owner}:${index}`, path: String(index), row: null, kind: "add" as const, label: owner, name: owner, variable: false,
      currentValue: "", newValue: "", canDiscard: true,
    })),
  });

  it("shows a restored Volume once, discarded as a whole through its placement", () => {
    const merged = mergeRestoreGroups(
      [group("store", "new", "create", 1), group("store", "web", "update", 1)],
      [group("placement", "new", "create", 1), group("placement", "other", "update", 2)],
    );
    expect(merged.map(({ owner, nodeId, changeCount }) => ({ owner, nodeId, changeCount }))).toEqual([
      { owner: "placement", nodeId: "new", changeCount: 2 },
      { owner: "store", nodeId: "web", changeCount: 1 },
      { owner: "placement", nodeId: "other", changeCount: 2 },
    ]);
    expect(merged[0]?.rows.map((row) => row.canDiscard)).toEqual([true, false]);
  });

  it("keeps a restore the Store has not listed yet", () => {
    expect(mergeRestoreGroups([], [group("placement", "new", "create", 1)]).map(({ nodeId }) => nodeId)).toEqual(["new"]);
  });
});
