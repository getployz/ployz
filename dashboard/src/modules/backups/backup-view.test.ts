import type { BucketContents, BucketPlace, ClusterBackups, FailedBackup } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { volumeStatus } from "./backup-view";
import { type BackupsOverview, type HeldVolumes, overviewOf } from "./backups";

const place = (bucket: string): BucketPlace => ({ endpoint: "https://s3.example/", bucket });
const of = { volume: "v1", namespace: "shop--production", name: "data" };

const read = (bucket: string, uploads: number): BucketContents => ({
  state: "read",
  record: "r",
  bucket: { ...place(bucket), region: "auto", generation: 1 },
  volumes: [{
    volume: of.volume,
    backups: Array.from({ length: uploads }, (_, upload) => ({ upload, tier: "hourly", snapped: 1, guid: "1", manifest: `m${upload}`, bound: 1, kept_until: 2 })),
  }],
});

const statusIn = (chosen: BucketContents, failed: readonly FailedBackup[] = [], volumes: HeldVolumes | null = null) => {
  const listed: ClusterBackups = {
    buckets: [{ place: place("old"), contents: read("old", 1) }, { place: place("new"), contents: chosen }],
    backed_up: [{ of, bucket: place("new") }],
    named: [of],
    generation: 1,
  };
  const overview = overviewOf(listed, failed, (namespace) => namespace, volumes);
  return overview.state === "ready" ? overview.volumes.map((volume) => volumeStatus(volume).label) : null;
};

describe("a volume that changed buckets", () => {
  it.each([
    ["Starts within the hour", read("new", 0)],
    ["Couldn't read", { state: "unread", why: "The bucket refused this key." }],
    ["Backed up", read("new", 1)],
  ] satisfies ReadonlyArray<readonly [string, BucketContents]>)("says %s from its own bucket, whatever its old one holds", (label, chosen) => {
    expect(statusIn(chosen)).toEqual([label]);
  });
});

describe("a volume whose last backup failed", () => {
  it.each([
    ["Last backup failed", { bucket: place("new"), at: 2 }],
    ["Backed up", { bucket: place("new"), at: 0 }],
    ["Backed up", { bucket: place("old"), at: 2 }],
  ] satisfies ReadonlyArray<readonly [string, Pick<FailedBackup, "bucket" | "at">]>)("says %s unless a newer backup landed or it changed buckets", (label, failed) => {
    expect(statusIn(read("new", 1), [{ volume: of.volume, reason: "no", ...failed }])).toEqual([label]);
  });
});

const only = (contents: BucketContents, volumes: HeldVolumes | null, chosen = true) => overviewOf({
  buckets: [{ place: place("new"), contents }],
  backed_up: chosen ? [{ of, bucket: place("new") }] : [],
  named: chosen ? [of] : [],
  generation: 1,
}, [], (namespace) => namespace, volumes);

const labels = (overview: BackupsOverview) => overview.state === "ready" ? overview.volumes.map((volume) => volumeStatus(volume).label) : null;

describe("a volume whose backups in a readable bucket can't be read", () => {
  const unread: BucketContents = {
    state: "read", record: "r", bucket: { ...place("new"), region: "auto", generation: 1 }, volumes: [], unread: [{ volume: of.volume, why: "damaged" }],
  };
  it.each([["still backed up", true], ["no longer backed up", false]] as const)("is listed while %s", (_, chosen) => {
    expect(labels(only(unread, null, chosen))).toEqual(["Couldn't read"]);
  });

  it("is listed after it moved to a new bucket and was deleted", () => {
    const moved: ClusterBackups = {
      buckets: [{ place: place("old"), contents: unread }, { place: place("new"), contents: read("new", 0) }],
      backed_up: [{ of, bucket: place("new") }], named: [of], generation: 1,
    };
    expect(labels(overviewOf(moved, [], (namespace) => namespace, { copies: [], mounted: [] }))).toEqual(["Couldn't read"]);
  });
});

describe("a backed-up volume", () => {
  const deleted: HeldVolumes = { copies: [], mounted: [] };
  const copy = (server: string) => ({ server, dockerName: "shop--production_data" });

  it.each([
    ["Deleted", "no server holds it", deleted],
    ["Deleted", "another volume took its name", { copies: [copy("a")], mounted: [{ ...copy("a"), volumeOrigin: "v2" }] }],
    ["Backed up", "another volume took its name on one server and a second still holds it", { copies: [copy("a"), copy("b")], mounted: [{ ...copy("a"), volumeOrigin: "v2" }] }],
    ["Backed up", "a service mounts it", { copies: [copy("a")], mounted: [{ ...copy("a"), volumeOrigin: of.volume }] }],
    ["Backed up", "a server didn't answer", null],
  ] satisfies ReadonlyArray<readonly [string, string, HeldVolumes | null]>)("says %s when %s", (label, _, volumes) => {
    expect(labels(only(read("new", 1), volumes))?.[0]?.split(" · ")[0]).toBe(label);
  });

  it("leaves the page once it's deleted and its backups are gone, and no longer keeps its bucket in use", () => {
    expect(only(read("new", 0), deleted)).toMatchObject({ volumes: [], buckets: [{ backsUp: [], backsUpDeleted: [of] }] });
  });
});
