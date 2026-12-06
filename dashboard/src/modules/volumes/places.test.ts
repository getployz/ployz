import type { VolumeListing } from "@ployz/sdk";
import { expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { handoffName, recoveryService } from "#/modules/volumes/places";

const volume = (fields: Partial<VolumeListing>) => asTestDouble<VolumeListing>()({ mounts: [], deployed: true, change: null, ...fields });

it("names the Service a staged move took from a Volume, so a move that handed off and never deployed can still start it again", () => {
  const source = volume({ id: "a", name: "pg-data" });
  const moved = volume({ id: "b", name: "pg-data-2", deployed: false, change: "create",
    mounts: [{ service: "postgres", path: "/var/lib/postgresql/data" }], restore: { from: "pg-data", at: 1, moved: true, state: "pending" } });
  expect(recoveryService(source, [source, moved])).toBe("postgres");
});

it("names no Service for a Volume nothing moved from and nothing mounts", () => {
  const lone = volume({ id: "a", name: "pg-data" });
  const restored = volume({ id: "b", name: "pg-data-2", mounts: [{ service: "postgres", path: "/data" }], restore: { from: "pg-data", at: 1, moved: false, state: "pending" } });
  expect(recoveryService(lone, [lone, restored])).toBeNull();
});

it("asks for the Volume a half-finished move is leaving, not the one that Volume itself was moved from", () => {
  const b = { name: "pg-data-2", dockerVolume: "shop_vol-b", movedFrom: "shop_vol-a" };
  const c = volume({ id: "c", name: "pg-data-3", deployed: false, mounts: [{ service: "postgres", path: "/data" }],
    restore: { from: "pg-data-2", at: 1, moved: true, state: "pending" } });
  expect(handoffName(b, [volume({ id: "b", name: "pg-data-2" }), c])).toBe("shop_vol-b");
  expect(handoffName(b, [volume({ id: "b", name: "pg-data-2" })])).toBe("shop_vol-a");
});
