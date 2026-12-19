import type { RuntimeView, Sealing } from "@ployz/sdk";
import { describe, expect, it } from "vitest";

import {
  runtimeViewFixture,
  machineFixture,
  machineRowFixture,
} from "#/modules/runtime/runtime-rows.test-fixture";

import { keyHolders, sealingHolders } from "./sealing-holders";

const KEY = `${"A".repeat(43)}=`;
const SEALING = {
  held: { kind: "held", public_key: KEY },
  needs_access: { kind: "needs_access" },
  awaits_recovery: { kind: "awaits_recovery", public_key: KEY },
  unknown: null,
} as const satisfies Record<string, Sealing | null>;

const frame = (servers: Record<string, keyof typeof SEALING>): RuntimeView =>
  runtimeViewFixture({
    machines: Object.entries(servers).map(([id, sealing]) => {
      const machine = machineFixture(id, id);
      return machineRowFixture({
        machine: { ...machine, runtime: { ...machine.runtime, sealing: SEALING[sealing] } },
      });
    }),
  });

describe("sealingHolders", () => {
  it("splits Servers into those holding the Sealing Key and those still lacking it", () => {
    expect(sealingHolders(frame({ m1: "held", m2: "needs_access", m3: "awaits_recovery", m4: "held" }))).toEqual({
      held: ["m1", "m4"],
      lacking: ["m2", "m3"],
    });
  });

  it("leaves out a Server that doesn't report sealing", () => {
    expect(sealingHolders(frame({ m1: "unknown", m2: "held" }))).toEqual({ held: ["m2"], lacking: [] });
  });

});

describe("keyHolders", () => {
  const trusted = { passkeys: ["pass000001"], devices: ["devi000001"] };
  it.each([
    ["only Servers", [], [], { copies: 0, serversOnly: true }],
    ["a trusted passkey's copy in Cloud", [{ kind: "passkey", code: "pass000001" }], [], { copies: 1, serversOnly: false }],
    ["a copy a Server made", [], ["devi000001"], { copies: 1, serversOnly: false }],
    ["the same holder twice", [{ kind: "device", code: "devi000001" }], ["devi000001"], { copies: 1, serversOnly: false }],
    ["a copy of a key no Server trusts", [{ kind: "passkey", code: "gone000001" }], [], { copies: 0, serversOnly: true }],
    ["a passkey's code filed as a Device", [{ kind: "device", code: "pass000001" }], [], { copies: 0, serversOnly: true }],
  ] as const)("counts %s", (_, cloudCopies, serverCopies, expected) => {
    expect(keyHolders({ servers: 2, cloudCopies, trusted, serverCopies })).toEqual({ servers: 2, ...expected });
  });

  it("earns no warning when a Server can't say who holds a copy, or none holds the key", () => {
    expect(keyHolders({ servers: 2, cloudCopies: [], trusted, serverCopies: null }).serversOnly).toBe(false);
    expect(keyHolders({ servers: 0, cloudCopies: [], trusted, serverCopies: [] }).serversOnly).toBe(false);
  });
});
