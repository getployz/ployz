import { describe, expect, it } from "vitest";
import { dialTimingFields, nativeDialTimingFields } from "./server-access-diagnostics";

describe("Server Access dial diagnostics", () => {

  it("emits no capability or relay address even if they enter the input", () => {
    const fixture = {
      totalMs: 72,
      stage: "set_management_client",
      outcome: "answered",
      sampled: true,
      correlation: "0011223344556677",
      capability: "ployz1:private-fixture",
      relayUrl: "https://secret-relay.example.com",
    } as const;
    const fields = dialTimingFields(fixture);
    const logged = JSON.stringify(fields);
    expect(logged).toContain('"totalMs":72');
    expect(logged).not.toContain("ployz1:private-fixture");
    expect(logged).not.toContain("secret-relay.example.com");
    const nativeFixture = {
      totalMs: 72, pathKind: "relayed", outcome: "answered", proofMs: 2,
      capability: "ployz1:private-fixture", relayUrl: "https://secret-relay.example.com",
    } as const;
    const native = nativeDialTimingFields(nativeFixture);
    expect(JSON.stringify(native)).not.toContain("private-fixture");
    expect(JSON.stringify(native)).not.toContain("secret-relay.example.com");
  });
});
