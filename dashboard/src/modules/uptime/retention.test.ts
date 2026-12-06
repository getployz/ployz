import { describe, expect, it } from "vitest";
import { clampSince } from "#/modules/uptime/retention";

const now = new Date("2026-10-11T10:05:00.000Z");
const at = (iso: string) => new Date(iso);

describe("clampSince", () => {

  it("keeps a since that is at or after the cutoff", () => {
    expect(clampSince("raw", at("2026-09-11T10:05:00.000Z"), now)).toEqual(at("2026-09-11T10:05:00.000Z"));
    expect(clampSince("raw", at("2026-10-10T10:05:00.000Z"), now)).toEqual(at("2026-10-10T10:05:00.000Z"));
  });

  it("moves a since 1 ms before the cutoff up to the cutoff", () => {
    expect(clampSince("raw", at("2026-09-11T10:04:59.999Z"), now)).toEqual(at("2026-09-11T10:05:00.000Z"));
  });

  it("lets hourly and incident reads reach 13 months back, which raw can't", () => {
    const since = at("2026-01-01T00:00:00.000Z");
    expect(clampSince("hourly", since, now)).toEqual(since);
    expect(clampSince("incidents", since, now)).toEqual(since);
    expect(clampSince("hourly", at("2020-01-01T00:00:00.000Z"), now)).toEqual(at("2025-09-11T10:05:00.000Z"));
    expect(clampSince("incidents", at("2020-01-01T00:00:00.000Z"), now)).toEqual(at("2025-09-11T10:05:00.000Z"));
  });
});

describe("retentionCutoff", () => {

});
