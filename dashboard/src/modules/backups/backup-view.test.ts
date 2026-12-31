import type { BucketContents, BucketPlace, ClusterBackups, FailedBackup } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { volumeStatus } from "./backup-view";
import { overviewOf } from "./backups";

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

const statusIn = (chosen: BucketContents, failed: readonly FailedBackup[] = []) => {
  const listed: ClusterBackups = {
    buckets: [{ place: place("old"), contents: read("old", 1) }, { place: place("new"), contents: chosen }],
    backed_up: [{ of, bucket: place("new") }],
    named: [of],
    generation: 1,
  };
  const overview = overviewOf(listed, failed, (namespace) => namespace);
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
