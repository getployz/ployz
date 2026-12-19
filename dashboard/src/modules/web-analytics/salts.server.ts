import "@tanstack/react-start/server-only";
import { randomBytes } from "node:crypto";
import { and, asc, eq, gte, inArray, lt, sql } from "drizzle-orm";
import { Clock, Effect } from "effect";
import { environmentOf } from "#/modules/places/places";
import { dayEnd, dayStart, localDay } from "#/modules/web-analytics/local-time";
import { analyticsSalt, analyticsSite } from "#/modules/web-analytics/tables";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";
import { NotFound, Validation } from "#/server/public-error";

export type AckSalt = { readonly day: string; readonly start: number; readonly end: number; readonly salt: string };
export type SaltAck = { readonly sites: ReadonlyArray<{ readonly namespace: string; readonly salts: ReadonlyArray<AckSalt> }> };

function isTimeZone(timezone: string) {
  try {
    new Intl.DateTimeFormat("en-US", { timeZone: timezone });
    return true;
  } catch {
    return false;
  }
}

export function siteDay(timezone: string, now: number, offset = 0) {
  return localDay(timezone, dayStart(timezone, localDay(timezone, now), offset));
}

export function saltWindow(day: string, timezone: string) {
  return { start: dayStart(timezone, day).getTime() / 1000, end: dayEnd(timezone, day).getTime() / 1000 };
}

const salts = (organizationId: string, namespace: string, days: ReadonlyArray<string>) =>
  days.map((day) => ({ organizationId, namespace, day, salt: randomBytes(32) }));

export const setSiteAnalytics = Effect.fn("WebAnalytics.setSite")(function* (
  organizationId: string,
  namespace: string,
  setting: { readonly enabled: boolean; readonly timezone?: string },
) {
  if (setting.timezone !== undefined && !isTimeZone(setting.timezone)) {
    return yield* new Validation({ message: `Unknown time zone ${setting.timezone}.`, field: "timezone" });
  }
  if (environmentOf(namespace) === null) return yield* new NotFound({ message: "Environment not found." });
  const now = yield* Clock.currentTimeMillis;
  const database = yield* Database;
  yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const [site] = yield* drizzle.insert(analyticsSite)
      .values({ organizationId, namespace, enabled: setting.enabled, ...(setting.timezone && { timezone: setting.timezone }) })
      .onConflictDoUpdate({
        target: [analyticsSite.organizationId, analyticsSite.namespace],
        set: { enabled: setting.enabled, ...(setting.timezone && { timezone: setting.timezone }), updatedAt: sql`now()` },
      })
      .returning({ timezone: analyticsSite.timezone });
    if (!setting.enabled || site === undefined) return;
    const days = [0, 1, 2].map((offset) => siteDay(site.timezone, now, offset));
    yield* drizzle.insert(analyticsSalt).values(salts(organizationId, namespace, days)).onConflictDoNothing();
  }));
});

export const withholdToday = Effect.fn("WebAnalytics.withholdToday")(function* (organizationId: string, namespace: string) {
  const now = yield* Clock.currentTimeMillis;
  const { drizzle } = yield* Database;
  const [site] = yield* drizzle.select({ timezone: analyticsSite.timezone }).from(analyticsSite)
    .where(and(eq(analyticsSite.organizationId, organizationId), eq(analyticsSite.namespace, namespace)));
  if (site === undefined) return;
  yield* drizzle.delete(analyticsSalt).where(and(
    eq(analyticsSalt.organizationId, organizationId),
    eq(analyticsSalt.namespace, namespace),
    // oxlint-disable-next-line anti-slop/postgres-clock-in-queries -- a day key, not a time: ingest names the same day from its own clock
    eq(analyticsSalt.day, siteDay(site.timezone, now)),
  ));
});

/** Keeps two UTC days back, which covers yesterday in every zone; Machines still ship yesterday's rows. */
export const pruneSalts = Effect.fn("WebAnalytics.pruneSalts")(function* (now: Date) {
  const { drizzle } = yield* Database;
  yield* drizzle.delete(analyticsSalt).where(lt(analyticsSalt.day, siteDay("UTC", now.getTime(), -2)));
});

export const ackSalts = Effect.fn("WebAnalytics.ack")(function* (organizationId: string) {
  if (!(yield* AppConfig).analyticsEnabled) return { sites: [] } satisfies SaltAck;
  const { drizzle } = yield* Database;
  const sites = yield* drizzle.select({ namespace: analyticsSite.namespace, timezone: analyticsSite.timezone })
    .from(analyticsSite)
    .where(and(eq(analyticsSite.organizationId, organizationId), eq(analyticsSite.enabled, true)));
  if (sites.length === 0) return { sites: [] } satisfies SaltAck;

  const now = yield* Clock.currentTimeMillis;
  yield* drizzle.insert(analyticsSalt)
    .values(sites.flatMap((site) => salts(organizationId, site.namespace, [siteDay(site.timezone, now, 1), siteDay(site.timezone, now, 2)])))
    .onConflictDoNothing();

  const windows = sites.map((site) => ({ ...site, from: siteDay(site.timezone, now, -1) }));
  const rows = yield* drizzle.select({ namespace: analyticsSalt.namespace, day: analyticsSalt.day, salt: analyticsSalt.salt })
    .from(analyticsSalt)
    .where(and(
      eq(analyticsSalt.organizationId, organizationId),
      inArray(analyticsSalt.namespace, sites.map((site) => site.namespace)),
      gte(analyticsSalt.day, windows.map((site) => site.from).reduce((earliest, from) => (from < earliest ? from : earliest))),
    ))
    .orderBy(asc(analyticsSalt.day));

  return {
    sites: windows.map((site) => ({
      namespace: site.namespace,
      salts: rows
        .filter((row) => row.namespace === site.namespace && row.day >= site.from)
        .map((row) => ({ day: row.day, ...saltWindow(row.day, site.timezone), salt: Buffer.from(row.salt).toString("base64url") })),
    })),
  } satisfies SaltAck;
});
