import { describe, expect, it } from "vitest";
import { visitorCapability } from "#/modules/agent/visitor-key.server";

const capability = (server: Buffer, seed: Buffer) => `ployz1:${Buffer.concat([server, seed]).toString("base64url")}`;

describe("a visitor capability", () => {
  // Catches a dial that names the wrong Server or keeps Cloud's own seed: ployzd reads these bytes as identity, then secret.
  it("keeps the Server's identity and carries the visitor seed in place of Cloud's", () => {
    const server = Buffer.alloc(32, 0xab);
    const visitor = Buffer.alloc(32, 0x07);
    expect(visitorCapability(capability(server, Buffer.alloc(32, 0xcc)), visitor)).toBe(capability(server, visitor));
  });

  it("refuses anything that isn't a ployz1 capability", () => {
    for (const malformed of ["ployz1:cloud:0000", "pk1_x", `ployz1:${"A".repeat(85)}`, ""]) {
      expect(visitorCapability(malformed, Buffer.alloc(32, 7)), malformed).toBeNull();
    }
  });
});
