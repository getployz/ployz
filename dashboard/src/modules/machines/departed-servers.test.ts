import { describe, expect, it } from "vitest";
import type { MachineId } from "@ployz/sdk";
import {
  runtimeViewFixture, machineFixture, machineRowFixture,
} from "#/modules/runtime/runtime-rows.test-fixture";
import { DEPARTED_GRACE_MS, departedServers } from "./departed-servers";

const id = (hex: string) => hex.repeat(32) as MachineId;
const now = new Date("2026-11-10T12:00:00Z");
const old = new Date(now.getTime() - DEPARTED_GRACE_MS);
const recent = new Date(now.getTime() - DEPARTED_GRACE_MS + 1);
const frame = (...listed: readonly (readonly [string, string])[]) => runtimeViewFixture({
  machines: listed.map(([hex, membership]) =>
    machineRowFixture({ machine: machineFixture(id(hex), `web-${hex}`), membership })),
});

describe("departedServers", () => {

  it("holds a row saved within the grace", () => {
    const rows = [{ machineId: id("b"), updatedAt: recent }];
    expect(departedServers(rows, frame(["a", "up"]), now)).toEqual({ departed: [], held: [id("b")] });
  });

  it("drops nothing on a frame where any Server does not read up, or that lists none", () => {
    const rows = [{ machineId: id("b"), updatedAt: old }];
    expect(departedServers(rows, frame(["a", "up"], ["c", "suspect"]), now)).toEqual({ departed: [], held: [] });
    expect(departedServers(rows, frame(), now)).toEqual({ departed: [], held: [] });
  });

  it("drops nothing while a Server's row is incomplete, and drops it once the rows are whole again", () => {
    const rows = [{ machineId: id("a"), updatedAt: old }, { machineId: id("b"), updatedAt: old }];
    const partial = { ...frame(["a", "up"]), incomplete: [{ kind: "machine" as const, key: id("b") }] };
    expect(departedServers(rows, partial, now)).toEqual({ departed: [], held: [] });
    expect(departedServers(rows, frame(["a", "up"]), now)).toEqual({ departed: [id("b")], held: [] });
  });
});
