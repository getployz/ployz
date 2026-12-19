import { it } from "@effect/vitest";
import { and, asc, eq } from "drizzle-orm";
import { Effect } from "effect";
import { expect } from "vitest";
import { ackSalts, pruneSalts, saltWindow, setSiteAnalytics, siteDay, withholdToday } from "#/modules/web-analytics/salts.server";
import { analyticsSalt, analyticsSite } from "#/modules/web-analytics/tables";
import { organization } from "#/modules/organization/tables";
import { Database } from "#/server/database.server";
import { seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000f401";
const OTHER = "00000000-0000-4000-8000-00000000f4ff";
const PRODUCTION = "shop--production";
const STAGING = "shop--staging";

it("a Sydney day is 23 hours on the first Sunday of October and starts at its own midnight", () => {
  expect(saltWindow("2026-10-03", "Australia/Sydney")).toEqual({ start: Date.UTC(2026, 9, 2, 14) / 1000, end: Date.UTC(2026, 9, 3, 14) / 1000 });
  const shift = saltWindow("2026-10-04", "Australia/Sydney");
  expect(shift).toEqual({ start: Date.UTC(2026, 9, 3, 14) / 1000, end: Date.UTC(2026, 9, 4, 13) / 1000 });
  expect(shift.end - shift.start).toBe(23 * 3600);
  expect(saltWindow("2026-10-05", "Australia/Sydney").start).toBe(shift.end);
});

it("a New York day is 23 hours when clocks spring forward and 25 when they fall back", () => {
  const spring = saltWindow("2026-03-08", "America/New_York");
  expect(spring).toEqual({ start: Date.UTC(2026, 2, 8, 5) / 1000, end: Date.UTC(2026, 2, 9, 4) / 1000 });
  expect(spring.end - spring.start).toBe(23 * 3600);
  const fall = saltWindow("2026-11-01", "America/New_York");
  expect(fall).toEqual({ start: Date.UTC(2026, 10, 1, 4) / 1000, end: Date.UTC(2026, 10, 2, 5) / 1000 });
  expect(fall.end - fall.start).toBe(25 * 3600);
});

it("a site's day is its own calendar day, not UTC's", () => {
  const at = Date.UTC(2026, 9, 15, 20);
  expect(siteDay("UTC", at)).toBe("2026-10-15");
  expect(siteDay("Australia/Sydney", at)).toBe("2026-10-16");
  expect(siteDay("Australia/Sydney", at, -1)).toBe("2026-10-15");
  expect(siteDay("America/New_York", Date.UTC(2026, 11, 31, 12), 2)).toBe("2027-01-02");
});

const setup = Effect.fn(function* (env: Readonly<Record<string, string>> = { ANALYTICS_ENABLED: "true" }) {
  const services = yield* storeTestCloud({ env });
  const provide = <A, E, R>(effect: Effect.Effect<A, E, R>) => effect.pipe(Effect.provide(services));
  yield* provide(seedStoreOrganization(ORGANIZATION, { name: "Acme", slug: "acme" }));
  const days = (namespace: string, organizationId = ORGANIZATION) => provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    return yield* drizzle.select({ day: analyticsSalt.day, salt: analyticsSalt.salt }).from(analyticsSalt)
      .where(and(eq(analyticsSalt.organizationId, organizationId), eq(analyticsSalt.namespace, namespace)))
      .orderBy(asc(analyticsSalt.day));
  }).pipe(Effect.orDie));
  return { provide, days };
});

it.live("turning a site on issues today and the next two days, and only on sites reach the ack", () => Effect.gen(function* () {
  const { provide, days } = yield* setup();
  expect(yield* provide(ackSalts(ORGANIZATION))).toEqual({ sites: [] });
  yield* provide(setSiteAnalytics(ORGANIZATION, PRODUCTION, { enabled: true, timezone: "Australia/Sydney" }));
  yield* provide(setSiteAnalytics(ORGANIZATION, STAGING, { enabled: false }));
  const now = Date.now();
  const issued = [0, 1, 2].map((offset) => siteDay("Australia/Sydney", now, offset));
  expect((yield* days(PRODUCTION)).map(({ day }) => day)).toEqual(issued);
  expect(yield* days(STAGING)).toEqual([]);

  const ack = yield* provide(ackSalts(ORGANIZATION));
  expect(ack.sites.map((site) => site.namespace)).toEqual([PRODUCTION]);
  expect(ack.sites[0]?.salts.map(({ day, start, end }) => ({ day, start, end })))
    .toEqual(issued.map((day) => ({ day, ...saltWindow(day, "Australia/Sydney") })));
  for (const { salt } of ack.sites[0]?.salts ?? []) {
    expect(salt).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(Buffer.from(salt, "base64url")).toHaveLength(32);
  }

  yield* provide(setSiteAnalytics(ORGANIZATION, PRODUCTION, { enabled: false }));
  expect(yield* provide(ackSalts(ORGANIZATION))).toEqual({ sites: [] });
  expect(yield* days(PRODUCTION)).toHaveLength(3);
}), 60_000);

it.live("an ack never recreates a withheld today, and keeps the salts it already issued", () => Effect.gen(function* () {
  const { provide, days } = yield* setup();
  yield* provide(setSiteAnalytics(ORGANIZATION, PRODUCTION, { enabled: true }));
  const before = yield* days(PRODUCTION);
  yield* provide(withholdToday(ORGANIZATION, PRODUCTION));
  const ack = yield* provide(ackSalts(ORGANIZATION));
  yield* provide(ackSalts(ORGANIZATION));
  const after = yield* days(PRODUCTION);
  expect(after).toEqual(before.slice(1));
  expect(ack.sites[0]?.salts.map(({ day, salt }) => ({ day, salt })))
    .toEqual(after.map(({ day, salt }) => ({ day, salt: Buffer.from(salt).toString("base64url") })));
}), 60_000);

it.live("an ack adds the next two days for an on site, and carries yesterday's salt but not older ones", () => Effect.gen(function* () {
  const { provide, days } = yield* setup();
  yield* provide(setSiteAnalytics(ORGANIZATION, PRODUCTION, { enabled: true, timezone: "America/New_York" }));
  const now = Date.now();
  const day = (offset: number) => siteDay("America/New_York", now, offset);
  yield* provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.delete(analyticsSalt).where(eq(analyticsSalt.day, day(2)));
    yield* drizzle.insert(analyticsSalt).values([-2, -1].map((offset) => ({
      organizationId: ORGANIZATION, namespace: PRODUCTION, day: day(offset), salt: Buffer.alloc(32, offset + 10),
    })));
  }).pipe(Effect.orDie));
  const ack = yield* provide(ackSalts(ORGANIZATION));
  expect((yield* days(PRODUCTION)).map((row) => row.day)).toEqual([-2, -1, 0, 1, 2].map(day));
  expect(ack.sites[0]?.salts.map((salt) => salt.day)).toEqual([-1, 0, 1, 2].map(day));
}), 60_000);

it.live("an unknown time zone is refused", () => Effect.gen(function* () {
  const { provide } = yield* setup();
  const refused = yield* provide(Effect.flip(setSiteAnalytics(ORGANIZATION, PRODUCTION, { enabled: true, timezone: "Mars/Olympus" })));
  expect(refused._tag).toBe("Validation");
}), 60_000);

it.live("a Namespace that spells no Environment is refused and gets no site or salts", () => Effect.gen(function* () {
  const { provide, days } = yield* setup();
  const bare = yield* provide(Effect.flip(setSiteAnalytics(ORGANIZATION, "shop-production", { enabled: true })));
  expect(bare._tag).toBe("NotFound");
  expect(yield* days("shop-production")).toEqual([]);
  const sites = yield* provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    return yield* drizzle.select().from(analyticsSite);
  }).pipe(Effect.orDie));
  expect(sites).toEqual([]);
}), 60_000);

it.live("two Organizations with the same Environment name each get their own salts", () => Effect.gen(function* () {
  const { provide, days } = yield* setup();
  yield* provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.insert(organization).values({ id: OTHER, name: "Other", slug: "other" });
  }).pipe(Effect.orDie));
  yield* provide(setSiteAnalytics(ORGANIZATION, PRODUCTION, { enabled: true }));
  yield* provide(setSiteAnalytics(OTHER, PRODUCTION, { enabled: true }));
  const [mine, theirs] = [yield* days(PRODUCTION), yield* days(PRODUCTION, OTHER)];
  expect(mine).toHaveLength(3);
  expect(theirs).toHaveLength(3);
  expect(mine.map(({ salt }) => Buffer.from(salt).toString("hex"))).not.toEqual(theirs.map(({ salt }) => Buffer.from(salt).toString("hex")));
  expect((yield* provide(ackSalts(OTHER))).sites.map((site) => site.namespace)).toEqual([PRODUCTION]);
}), 60_000);

it.live("a Self-hosted Cloud without ANALYTICS_ENABLED acks no salts, even for an on site", () => Effect.gen(function* () {
  const { provide, days } = yield* setup({});
  yield* provide(setSiteAnalytics(ORGANIZATION, PRODUCTION, { enabled: true }));
  expect(yield* days(PRODUCTION)).toHaveLength(3);
  expect(yield* provide(ackSalts(ORGANIZATION))).toEqual({ sites: [] });
}), 60_000);

it.live("pruning keeps the salts from two UTC days back onward", () => Effect.gen(function* () {
  const { provide, days } = yield* setup();
  yield* provide(setSiteAnalytics(ORGANIZATION, PRODUCTION, { enabled: true, timezone: "UTC" }));
  const now = Date.now();
  const day = (offset: number) => siteDay("UTC", now, offset);
  yield* provide(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.insert(analyticsSalt).values([-4, -3, -2, -1].map((offset) => ({
      organizationId: ORGANIZATION, namespace: PRODUCTION, day: day(offset), salt: Buffer.alloc(32, offset + 10),
    })));
  }).pipe(Effect.orDie));
  yield* provide(pruneSalts(new Date(now)));
  expect((yield* days(PRODUCTION)).map((row) => row.day)).toEqual([-2, -1, 0, 1, 2].map(day));
}), 60_000);
