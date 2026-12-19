import { expect, it } from "vitest";
import { type BackedUpVolume, eligibleVolumes, withUnprotected } from "./backups";
import { type VolumeListing } from "#/modules/config-store/store-view-types";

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
    volume: { environment, id: "1", name: "pg-data" }, backups: [{ manifest: "m", tier: "hourly", snappedAt: 1, keptUntil: 2, sizeLimit: 3, guid: "g" }],
  };
  expect(withUnprotected([backedUp], eligible)).toEqual([
    backedUp,
    { origin: "origin-pg-clean", name: "pg-clean", environment, volume: { environment, id: "2", name: "pg-clean" }, backups: [] },
  ]);
});

