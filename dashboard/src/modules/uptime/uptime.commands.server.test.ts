import { Effect, Fiber } from "effect";
import { FAILURE_CLASSES, PHASES, type UptimePoint } from "./uptime-status";
import { tally } from "./uptime";
import { TestClock } from "effect/testing";
import { expect, it } from "vitest";
import type { ServiceUptime } from "./uptime-status";
import { responseSeries, whileChecking } from "./uptime.commands.server";

const uptime = (answered: boolean): ServiceUptime => ({
  at: 0,
  check: { id: "check", url: "https://web.example", intervalSeconds: 60 },
  status: "up", uptime: 1, points: [], checks: [], latest: [], incidents: [], regions: {},
  probe: { requestedAt: "2026-10-12T00:00:00.000Z", answered },
});

/** Runs `whileChecking` over reads that answer on the `answersOn`th, with a minute of test time to wait in. */
const wait = (answersOn: number) => Effect.runPromise(Effect.gen(function* () {
  let reads = 0;
  const read = Effect.sync(() => uptime(++reads >= answersOn));
  const fiber = yield* Effect.forkChild(whileChecking(read));
  yield* TestClock.adjust("1 minute");
  const last = yield* Fiber.join(fiber);
  return { reads, answered: last?.probe?.answered };
}).pipe(Effect.provide(TestClock.layer())));

it("stops waiting once the checker answers, after one more read for the round's results", async () => {
  expect(await wait(3)).toEqual({ reads: 4, answered: true });
});

it("gives up on a round the checker never answers within 10 s, so the CLI's 15 s request still gets an answer", async () => {
  const { reads, answered } = await wait(Infinity);
  expect(answered).toBe(false);
  expect(reads).toBeGreaterThanOrEqual(9);
  expect(reads).toBeLessThanOrEqual(11);
});

const NOW = Date.parse("2026-10-12T01:00:00.000Z");

const point = (region: string, minutesAgo: number, ms: number | null): UptimePoint => ({
  at: new Date(NOW - minutesAgo * 60_000).toISOString(),
  region,
  probes: 1,
  failures: tally(FAILURE_CLASSES, (cls) => ms === null && cls === "status" ? 1 : 0),
  medianMs: ms,
  maxMs: ms,
  phaseMsSum: tally(PHASES, () => 0),
  lastError: null,
});

it("lists every region on the series' grid, a region whose probes all failed included, so an agent sees which one is down", () => {
  const read: ServiceUptime = {
    ...uptime(true),
    at: NOW,
    points: [point("ams", 30, 120), point("ams", 10, 140), point("iad", 30, null), point("iad", 10, null)],
    regions: { ams: "Amsterdam", iad: null },
  };
  const { series } = responseSeries(read, { from: "1h", to: "now" });
  expect(series.map((entry) => entry.name)).toEqual(["all regions", "Amsterdam", "iad"]);
  expect(series.every((entry) => entry.ms.length === series[0]?.ms.length && entry.ms.length <= 60)).toBe(true);
  expect(series[1]?.ms.filter((ms) => ms !== null)).toEqual([120, 140]);
  expect(series[2]?.ms.every((ms) => ms === null)).toBe(true);
  expect(series[0]?.ms.filter((ms) => ms !== null)).toEqual([120, 140]);
});

it("keeps the only region of a single-region install", () => {
  const read: ServiceUptime = { ...uptime(true), at: NOW, points: [point("ams", 10, 90)], regions: { ams: null } };
  expect(responseSeries(read, { from: "1h", to: "now" }).series.map((entry) => entry.name)).toEqual(["all regions", "ams"]);
});
