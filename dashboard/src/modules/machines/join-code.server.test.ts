import { describe, expect, it } from "vitest";
import { joinCode } from "#/modules/machines/join-code.server";

describe("join code", () => {
  it("matches the Rust engine for the same Machine ID, WireGuard key and Waypost key", () => {
    const publicKey = Array.from({ length: 32 }, (_, index) => index);
    const waypostKey = Array.from({ length: 32 }, (_, index) => index + 32);
    expect(joinCode("0123456789abcdef0123456789abcdef", publicKey, waypostKey)).toBe("hepa53vx2rtv2z564bzc");
  });
});
