import "@tanstack/react-start/server-only";
import type { ActivityEvent, EventsAnswer, EventsQuery } from "@ployz/sdk";
import { type SQL, sql } from "drizzle-orm";
import { Effect } from "effect";
import { refused } from "#/lib/refusal";
import type { StoreResult } from "#/modules/config-store/store.contract";
import { type Caller, callerEnvironment } from "#/modules/identity/actor";
import { refusedFor } from "#/modules/operations/gate.server";
import { Database } from "#/server/database.server";

export const ACTIVITY_LIMIT = 200;

/** Where a page of Activity starts and what it keeps; `namespaces` null reads every Namespace. */
export type ActivityFilter = {
  readonly namespaces: ReadonlyArray<string> | null;
  readonly namespace: string | null;
  readonly service: string | null;
  readonly servers: boolean;
  readonly since: number | null;
  readonly before: { readonly at: number; readonly key: string } | null;
  readonly limit: number;
};

type Row = {
  at: string;
  key: string;
  kind: ActivityEvent["kind"];
  detail: string;
  server: string | null;
  namespace: string | null;
  service: string | null;
  deployment: string | null;
  actor: string | null;
  staged_by: string | null;
};

const CURSOR = /^(\d{1,16}):(.{1,200})$/;

/** The `before` cursor a page's `next` carries, or null for a cursor this read never wrote. */
export const parseCursor = (cursor: string) => {
  const [, at, key] = CURSOR.exec(cursor) ?? [];
  return at === undefined || key === undefined ? null : { at: Number(at), key };
};

const ms = (column: SQL) => sql`floor(extract(epoch from ${column}) * 1000)::bigint`;
const fromMs = (at: number) => sql`to_timestamp(${at}::double precision / 1000)`;

/** Each source as one bounded, newest-first branch over `column`, so its index answers it. */
const branch = (select: SQL, column: SQL, at: SQL, key: SQL, where: SQL, { since, before, limit }: ActivityFilter) => sql`(${select}
  where ${where}
    ${since === null ? sql`` : sql`and ${column} >= ${fromMs(since)}`}
    ${before === null ? sql`` : sql`and ${column} < ${fromMs(before.at + 1)} and (${at}, ${key}) < (${before.at}::bigint, ${before.key})`}
  order by ${column} desc, ${key} desc limit ${limit + 1})`;

/** Crash and health rows carry `namespace/service`; this keeps the ones the filter admits. */
const runtimeScope = (column: SQL, { namespaces, namespace, service }: ActivityFilter) => {
  const parts: SQL[] = [];
  if (namespaces !== null) parts.push(namespaces.length === 0 ? sql`false` : sql`split_part(${column}, '/', 1) in (${sql.join(namespaces.map((one) => sql`${one}`), sql`, `)})`);
  if (namespace !== null) parts.push(service === null ? sql`split_part(${column}, '/', 1) = ${namespace}` : sql`${column} = ${`${namespace}/${service}`}`);
  return parts.length === 0 ? sql`true` : sql.join(parts, sql` and `);
};

/** Activity's rows from Cloud's own tables, newest first, one more than `limit` so the caller knows a next page exists. */
export const activityRows = Effect.fn("Activity.rows")(function* (organizationId: string, filter: ActivityFilter) {
  const { drizzle } = yield* Database;
  const runtime = (table: "crash_event" | "health_event", kind: "crash" | "health", detail: SQL) => branch(
    sql`select ${ms(sql`e.occurred_at`)} as at, ${`${kind}:`} || e.id as key, ${kind} as kind, ${detail} as detail,
      coalesce(m.machine_name, e.machine_id) as server, split_part(e.service_name, '/', 1) as namespace,
      split_part(e.service_name, '/', 2) as service, null::bigint as deployment, null::text as actor, null::text as staged_by
    from ${sql.identifier(table)} e
      left join organization_machine m on m.organization_id = e.organization_id and m.machine_id = e.machine_id`,
    sql`e.occurred_at`,
    ms(sql`e.occurred_at`),
    sql`${`${kind}:`} || e.id`,
    sql`e.organization_id = ${organizationId} and ${runtimeScope(sql`e.service_name`, filter)}`,
    filter,
  );
  const branches = [
    runtime("crash_event", "crash", sql`case when e.oom then 'oom' else coalesce('exit:' || e.exit_code, 'exit') end`),
    runtime("health_event", "health", sql`e.health`),
  ];
  if (filter.servers) {
    branches.push(
      branch(
        sql`select ${ms(sql`m.created_at`)} as at, 'joined:' || m.machine_id as key, 'server' as kind, 'joined' as detail,
          coalesce(m.machine_name, m.machine_id) as server, null::text as namespace, null::text as service, null::bigint as deployment, null::text as actor,
          null::text as staged_by
        from organization_machine m`,
        sql`m.created_at`, ms(sql`m.created_at`), sql`'joined:' || m.machine_id`, sql`m.organization_id = ${organizationId}`, filter,
      ),
    );
  }
  const { before } = filter;
  return yield* drizzle.execute<Row>(sql`
    select * from (${sql.join(branches, sql` union all `)}) activity
    ${before === null ? sql`` : sql`where (at, key) < (${before.at}::bigint, ${before.key})`}
    order by at desc, key desc limit ${filter.limit + 1}`, "objects");
});

const HEALTH_TEXT = new Map([
  ["healthy", "Healthy"],
  ["failing", "Healthcheck failing"],
  ["unhealthy", "Unhealthy"],
]);

const textOf = ({ kind, detail }: Row) => {
  switch (kind) {
    case "crash":
      if (detail === "oom") return "Out of memory";
      return detail.startsWith("exit:") ? `Exited with code ${detail.slice(5)}` : "Exited";
    case "health":
      return HEALTH_TEXT.get(detail) ?? detail;
    case "deployment":
      return detail;
    case "server":
      return detail === "joined" ? "Server joined" : "Server removed";
  }
};

/**
 * Activity for `caller`: crashes and healthcheck changes in the Namespaces it may read with `metrics:read`, and, when it
 * names no Environment and may read Servers Organization-wide, Servers joining.
 */
export const readActivity = Effect.fn("Activity.read")(function* (caller: Caller, query: EventsQuery) {
  const lacking = refusedFor(caller, "metrics:read", "store");
  if (lacking !== null) return lacking;
  if (query.limit < 1 || query.limit > ACTIVITY_LIMIT) return refused("invalid_argument", `Ask for 1 to ${ACTIVITY_LIMIT} rows.`);
  if (query.service !== null && query.namespace === null) return refused("invalid_argument", "Name the Service's Environment too.");
  const before = query.before === null ? null : parseCursor(query.before);
  if (query.before !== null && before === null) return refused("invalid_argument", "That page cursor isn't one Activity wrote.");
  // Cloud no longer knows which Namespace is which Environment's, so a caller held to Environments reads none.
  const held = callerEnvironment(caller) !== undefined;
  if (held && query.namespace !== null) {
    const outside = refusedFor(caller, "metrics:read", "organization");
    if (outside !== null) return outside;
  }
  const namespaces = held ? [] : null;
  const rows = yield* activityRows(caller.organization.id, {
    namespaces,
    namespace: query.namespace,
    service: query.service,
    servers: query.namespace === null && refusedFor(caller, "servers:read", "organization") === null,
    since: query.since === null ? null : query.since * 1000,
    before,
    limit: query.limit,
  });
  const shown = rows.slice(0, query.limit);
  const last = shown.at(-1);
  const answer: EventsAnswer = {
    events: shown.map((row) => ({
      at: Math.floor(Number(row.at) / 1000),
      kind: row.kind,
      text: textOf(row),
      server: row.server,
      environment: null,
      service: row.service,
      deployment: row.deployment === null ? null : Number(row.deployment),
      actor: row.actor,
      staged_by: row.staged_by,
    })),
    next: rows.length > query.limit && last !== undefined ? `${last.at}:${last.key}` : null,
  };
  return { ok: true, value: answer } satisfies StoreResult<EventsAnswer>;
});
