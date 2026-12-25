import { expect, it } from "vitest";
import { firstServerRegion, regionLabels, regionOptions } from "./server-region-rules";

const server = (subnet: string | null, region: string | null, joinedAt: number | null = null) => ({ subnet, joinedAt, region });

it("starts a new Environment where the Server that joined first is, though a newer one reused a lower subnet", () => {
  expect(firstServerRegion([server("10.210.0.0/24", "default", 2_000), server("10.210.1.0/24", "syd", 1_000)])).toBe("syd");
});

it("lists the default region and each region the Servers are in, leaving out a label that is no region", () => {
  expect(regionLabels([{ region: "eu_west.1" }, { region: "eu/west" }, { region: null }, { region: "fsn" }])).toEqual(["default", "eu_west.1", "fsn"]);
});

it("offers every named region, one no Server is in too", () => {
  const options = regionOptions([{ name: "server-2", region: "syd" }, { name: "server-1", region: "SYD" }], [{ key: "fsn", name: "Falkenstein" }, { key: "syd", name: "Sydney" }]);
  expect(options).toEqual([
    { key: "fsn", name: "Falkenstein", servers: [] },
    { key: "syd", name: "Sydney", servers: ["server-1", "server-2"] },
  ]);
});
