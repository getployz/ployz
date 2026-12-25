import "@tanstack/react-start/server-only";
import { and, eq, gte, inArray, lt, lte, sql } from "drizzle-orm";
import type { NodePgDatabase } from "drizzle-orm/node-postgres";
import { Data, Effect } from "effect";
import type { ChangeSource } from "#/collections/change-log/change-log.sources";
import { organizationChangeLog as change } from "#/collections/change-log/tables";
import { organization } from "#/modules/organization/tables";
import { Database } from "#/server/database.server";
import { checkedNow } from "#/db/tables";

/** The xid horizon: every transaction below it has finished. */
const horizon = sql`pg_snapshot_xmin(pg_current_snapshot())`;

export class OrganizationChangeLogFailure extends Data.TaggedError("OrganizationChangeLogFailure")<{
  readonly cause: unknown;
}> {}

/**
 * Everything an Organization logged between `since` and `cursor`, merged across log rows.
 * `full` means read everything: there was no `since`, a logged statement touched too many rows
 * to name them, or `since` is below the oldest retained change, so retention deleted changes it may need. Both kinds name
 * the source tables that logged changes, so the change stream can still name their collections.
 */
export type ChangeWindow =
  | { kind: "full"; cursor: string; sourceTables: ChangeSource[] }
  | { kind: "delta"; cursor: string; sourceTables: ChangeSource[]; changed: string[]; deleted: string[] };

/**
 * The cursor is the xid horizon, not the seq: seq order is insert order, so a transaction
 * with an older xid can log a later seq, and a seq cursor would skip the earlier one.
 * Every transaction below the horizon has finished, so a window never misses a row, and
 * a slow transaction only delays the windows after it.
 *
 * Retention keeps every row at or above some xid, so the oldest retained xid is a fence:
 * a `since` below it may have lost changes. An empty log has no fence and loses nothing.
 */
export const readChangeWindow = Effect.fn("OrganizationChangeLog.readWindow")(function* (input: {
  organizationId: string;
  since: string | undefined;
  sourceTables?: readonly ChangeSource[];
}) {
  const database = yield* Database;
  // Without `since` the reader starts at the horizon and sees no rows.
  const since = input.since ?? null;
  // Source tables are ChangeSource: only the triggers attached to changeSources' tables write the log.
  const [window] = yield* database.drizzle.execute<{
    cursor: string;
    expired: boolean;
    sourceTables: ChangeSource[];
    fullRead: boolean;
    changed: string[];
    deleted: string[];
  }>(sql`
    with horizon as (select ${horizon} as xid),
      logged as (select * from ${change} where ${and(
        eq(change.organizationId, input.organizationId),
        gte(change.xid, sql`${since}::xid8`),
        sql`${change.xid} < (select xid from horizon)`,
        input.sourceTables ? inArray(change.sourceTable, [...input.sourceTables]) : undefined,
      )})
    select (select xid::text from horizon) as "cursor",
      coalesce(${since}::xid8 < (select min(${change.xid}) from ${change}), false) as "expired",
      array(select distinct source_table from logged) as "sourceTables",
      coalesce((select bool_or(all_rows) from logged), false) as "fullRead",
      array(select distinct unnest(changed_ids) from logged) as "changed",
      array(select distinct unnest(deleted_ids) from logged) as "deleted"
  `, "objects").pipe(Effect.mapError((cause) => new OrganizationChangeLogFailure({ cause })));
  if (!window) return yield* new OrganizationChangeLogFailure({ cause: "The change window query returned no row." });
  const { cursor, sourceTables, changed, deleted } = window;
  if (input.since === undefined || window.fullRead || window.expired) return { kind: "full", cursor, sourceTables } satisfies ChangeWindow;
  return { kind: "delta", cursor, sourceTables, changed, deleted } satisfies ChangeWindow;
});

/** One Organization's newest logged change to one source table. */
export interface LatestChange {
  readonly organizationId: string;
  readonly sourceTable: ChangeSource;
  readonly xid: string;
}

/**
 * The newest change to each source table of `organizationIds` between `since` and `cursor`, for readers that each hold
 * their own cursor at or after `since`: a reader missed a change exactly when that table's `xid` is at or past its cursor.
 * `existing` are the Organizations not deleted. One statement, so all of it is one snapshot.
 */
export const readLatestChanges = Effect.fn("OrganizationChangeLog.readLatest")(function* (connection: NodePgDatabase, input: {
  organizationIds: readonly string[];
  since: bigint;
}) {
  const ids = sql`any(${sql.param([...input.organizationIds])}::uuid[])`;
  const query = sql`
    with horizon as (select ${horizon} as xid),
      latest as (select ${change.organizationId} as "organizationId", ${change.sourceTable} as "sourceTable", max(${change.xid})::text as "xid"
        from ${change} where ${change.organizationId} = ${ids}
          and ${change.xid} >= ${input.since.toString()}::xid8 and ${change.xid} < (select xid from horizon)
        group by 1, 2)
    select (select xid::text from horizon) as "cursor",
      array(select ${organization.id}::text from ${organization} where ${organization.id} = ${ids}) as "existing",
      (select coalesce(json_agg(latest), '[]') from latest) as "changes"
  `;
  const { rows } = yield* Effect.tryPromise({
    try: () => connection.execute<{ cursor: string; existing: string[]; changes: LatestChange[] }>(query),
    catch: (cause) => new OrganizationChangeLogFailure({ cause }),
  });
  return rows[0] ?? (yield* new OrganizationChangeLogFailure({ cause: "The latest changes query returned no row." }));
});

/** A cursor at the current horizon, so reading from it sees only changes that commit afterwards. */
export const currentChangeCursor = Effect.fn("OrganizationChangeLog.currentCursor")(function* () {
  const database = yield* Database;
  const [row] = yield* database.drizzle.execute<{ cursor: string }>(sql`select ${horizon}::text as "cursor"`, "objects")
    .pipe(Effect.mapError((cause) => new OrganizationChangeLogFailure({ cause })));
  if (!row) return yield* new OrganizationChangeLogFailure({ cause: "The horizon query returned no row." });
  return row.cursor;
});

/**
 * Deletes changes older than 24 hours by xid, never at or past the horizon, so every row
 * left is newer than every row deleted and readers need no watermark. The newest logged
 * transaction always stays, so a quiet log keeps its fence instead of emptying.
 */
export const pruneChangeLog = Effect.fn("OrganizationChangeLog.prune")(function* () {
  const database = yield* Database;
  const retentionFence = database.drizzle.select({ xid: sql`max(${change.xid})` }).from(change)
    .where(lt(change.createdAt, sql`${checkedNow()} - interval '24 hours'`));
  const newest = database.drizzle.select({ xid: sql`max(${change.xid})` }).from(change);
  yield* database.drizzle.delete(change).where(and(
    lte(change.xid, sql`(${retentionFence})`),
    lt(change.xid, sql`(${newest})`),
    lt(change.xid, horizon),
  )).pipe(Effect.mapError((cause) => new OrganizationChangeLogFailure({ cause })));
});
