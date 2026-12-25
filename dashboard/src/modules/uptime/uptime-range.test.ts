import { describe, expect, it } from "vitest";
import { pointSource } from "./uptime-range";

const NOW = Date.parse("2026-10-11T12:30:00.000Z");
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;


describe("pointSource", () => {
  it("reads raw probes up to a day within raw retention, then hourly, then 6-hour buckets", () => {
    expect(pointSource({ from: NOW - DAY, to: NOW }, NOW)).toBe("raw");
    expect(pointSource({ from: NOW - 40 * DAY, to: NOW - 39 * DAY }, NOW)).toBe("hourly");
    expect(pointSource({ from: NOW - 7 * DAY, to: NOW }, NOW)).toBe("hourly");
    expect(pointSource({ from: NOW - 30 * DAY, to: NOW }, NOW)).toBe("sixHourly");
  });
});
