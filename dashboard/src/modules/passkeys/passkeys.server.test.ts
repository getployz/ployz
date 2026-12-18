import type { TrustedPasskey } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { approvalOf, type ServerPasskeys, trustedOnEveryAnswering } from "#/modules/passkeys/passkeys.server";

const trusted = (code: string, approvedBy: TrustedPasskey["approved_by"]) => ({
  code,
  trusted: { approved_by: approvedBy } as TrustedPasskey,
});

const server = (name: string, codes: readonly string[] | null): ServerPasskeys => ({
  id: null,
  server: name,
  passkeys: codes === null ? null : codes.map((code) => trusted(code, { by: "server" })),
  keys: null,
});

describe("approvalOf", () => {
  it("says a passkey Cloud holds is not approved until a Server lists it", () => {
    expect(approvalOf([trusted("bbbbbbbbbb", { by: "server" })], "aaaaaaaaaa")).toBeNull();
  });

  it("names the Device or the Server the Server reports as the approver", () => {
    expect(approvalOf([trusted("aaaaaaaaaa", { by: "device", code: "dddddddddd" })], "aaaaaaaaaa"))
      .toEqual({ by: "device", code: "dddddddddd" });
    expect(approvalOf([trusted("aaaaaaaaaa", { by: "server" })], "aaaaaaaaaa")).toEqual({ by: "server" });
  });

  it("claims no terminal approval for a call routed to the Server or an approver it can't name", () => {
    expect(approvalOf([trusted("aaaaaaaaaa", { by: "routed" })], "aaaaaaaaaa")).toEqual({ by: "trusted" });
    expect(approvalOf([trusted("aaaaaaaaaa", { by: "unknown" })], "aaaaaaaaaa")).toEqual({ by: "trusted" });
  });
});

describe("trustedOnEveryAnswering", () => {
  it("is empty when no Server answered", () => {
    expect(trustedOnEveryAnswering([])).toEqual(new Set());
    expect(trustedOnEveryAnswering([server("web-1", null), server("web-2", null)])).toEqual(new Set());
  });

  it("keeps only codes trusted on every answering Server, ignoring unanswered ones", () => {
    expect(trustedOnEveryAnswering([
      server("web-1", ["aaaaaaaaaa", "bbbbbbbbbb"]),
      server("web-2", ["bbbbbbbbbb", "cccccccccc"]),
      server("web-3", null),
    ])).toEqual(new Set(["bbbbbbbbbb"]));
    expect(trustedOnEveryAnswering([
      server("web-1", ["aaaaaaaaaa"]),
      server("web-2", []),
    ])).toEqual(new Set());
  });
});
