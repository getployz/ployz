import "@tanstack/react-start/server-only";
import { lt } from "drizzle-orm";
import { Effect } from "effect";
import { dayStart, localDay } from "#/modules/web-analytics/local-time";
import { analyticsSalt } from "#/modules/web-analytics/tables";
import { Database } from "#/server/database.server";

export type AckSalt = { readonly day: string; readonly start: number; readonly end: number; readonly salt: string };
export type SaltAck = { readonly sites: ReadonlyArray<{ readonly namespace: string; readonly salts: ReadonlyArray<AckSalt> }> };

export function siteDay(timezone: string, now: number, offset = 0) {
  return localDay(timezone, dayStart(timezone, localDay(timezone, now), offset));
}

/** Keeps two UTC days back, which covers yesterday in every zone; Machines still ship yesterday's rows. */
export const pruneSalts = Effect.fn("WebAnalytics.pruneSalts")(function* (now: Date) {
  const { drizzle } = yield* Database;
  yield* drizzle.delete(analyticsSalt).where(lt(analyticsSalt.day, siteDay("UTC", now.getTime(), -2)));
});

/** No site's salts: Cloud no longer knows which Namespace runs an Environment, so a Machine hashes no visits. */
export const ackSalts = (_organizationId: string) => Effect.succeed<SaltAck>({ sites: [] });
