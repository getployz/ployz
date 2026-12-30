import type { VolumeListing } from "@ployz/sdk";
import { expect, it } from "vitest";
import { type BackedUpVolume, eligibleVolumes, withUnprotected } from "./backups";
import { labelVolumesForNamespace } from "./backups.server";

const environment = { project: "shop", environment: "production" };

const volume = (id: string, name: string, overrides: Partial<VolumeListing> = {}): VolumeListing => ({
  id, name, origin: `origin-${name}`, deployed: true, shared_writes: false, storage_locked: false, change: null,
  storage: { kind: "provisioned", maximumBytes: 1 }, mounts: [{ service: "postgres", path: "/data" }],
  ...overrides,
});

it("lists every Volume a Server backs up, with no backups until its first one runs", () => {
  const volumes = [
    volume("1", "pg-data"),
    volume("2", "pg-clean"),
    volume("3", "shared", { shared_writes: true }),
    volume("4", "staged", { deployed: false }),
    volume("5", "unmounted", { mounts: [] }),
    volume("6", "cache"),
    volume("7", "docker", { storage: { kind: "docker" } }),
  ];
  const eligible = eligibleVolumes("shop-production", environment, volumes, new Set(["shop-production_vol-6"]));
  expect(eligibleVolumes("pv-abc-def", environment, volumes, new Set())).toEqual([]);

  const backedUp: BackedUpVolume = {
    origin: "origin-pg-data", name: "pg-data", environment,
    volume: { environment, id: "1", name: "pg-data" }, backups: [{ manifest: "m", tier: "hourly", snappedAt: 1, keptUntil: 2, sizeLimit: 3, guid: "g" }], failure: null,
  };
  const failed = [{ volume: "origin-pg-clean", name: "shop-production_vol-2", at: 5, reason: "no" }];
  expect(withUnprotected([backedUp], eligible, failed)).toEqual([
    backedUp,
    { origin: "origin-pg-clean", name: "pg-clean", environment, volume: { environment, id: "2", name: "pg-clean" }, backups: [], failure: { at: 5000, reason: "no" } },
  ]);
});

it("keeps volume names for trashed namespaces without marking them live or eligible", () => {
  const volumes = [volume("1", "pg-data")];
  const everBorn = [{ id: "2", name: "old-db", origin: "origin-old-db" }];
  const labeled = labelVolumesForNamespace(
    { namespace: "shop-production", project: "shop", environment: "production", trashed: true },
    volumes,
    everBorn,
    new Set(),
  );
  expect(labeled.eligible).toEqual([]);
  expect(labeled.named.get("origin-pg-data")).toEqual({ name: "pg-data", environment: null, live: null });
  expect(labeled.named.get("origin-old-db")).toEqual({ name: "old-db", environment: null, live: null });
});
