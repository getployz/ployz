import "@tanstack/react-start/server-only";
import type { ActivityEvent, EventsAnswer, EventsQuery } from "@ployz/sdk";
import { type SQL, sql } from "drizzle-orm";
import { Effect } from "effect";
import { plural } from "#/lib/plural";
import { refused } from "#/lib/refusal";
import type { StoreResult } from "#/modules/config-store/store.contract";
import { namespaceEnvironments, owners } from "#/modules/config-store/store-lookup.server";
import { type Caller, callerEnvironment } from "#/modules/identity/actor";
import { refusedFor } from "#/modules/operations/operations.server";
import { landsIn } from "#/modules/policy/decide";
import { settleAsks } from "#/modules/deploy-asks/deploy-asks.server";
import { Database } from "#/server/database.server";

export const ACTIVITY_LIMIT = 200;

const OWN_CHANGES = sql`(jsonb_array_length(a.keys) > 0 or a.upload is not null)`;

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

const deploymentScope = ({ namespaces, namespace }: ActivityFilter, column = sql`d.namespace`) => {
  const parts: SQL[] = [];
  if (namespaces !== null) parts.push(namespaces.length === 0 ? sql`false` : sql`${column} in (${sql.join(namespaces.map((one) => sql`${one}`), sql`, `)})`);
  if (namespace !== null) parts.push(sql`${column} = ${namespace}`);
  return parts.length === 0 ? sql`true` : sql.join(parts, sql` and `);
};

const stagedBy = sql`(select string_agg(distinct coalesce(x->'agent'->>'client', x->>'name'), ', ')
  from jsonb_array_elements(coalesce(d.staged_by, '[]')::jsonb) x
  where x->'agent' is not null or x->>'name' is distinct from d.admitted_by)`;

const VIA = sql`case a.via when 'local_mcp' then 'Local MCP' when 'remote_mcp' then 'Remote MCP' when 'cli' then 'CLI' when 'ci' then 'CI' else 'Ployz agent' end`;

/** Activity's rows from Cloud's own tables, newest first, one more than `limit` so the caller knows a next page exists. */
export const activityRows = Effect.fn("Activity.rows")(function* (organizationId: string, filter: ActivityFilter) {
  const { drizzle } = yield* Database;
  const runtime = (table: "crash_event" | "health_event", kind: "crash" | "health", detail: SQL) => branch(
    sql`select ${ms(sql`e.occurred_at`)} as at, ${`${kind}:`} || e.id as key, ${kind} as kind, ${detail} as detail,
      coalesce(m.machine_name, e.machine_id) as server, split_part(e.service_name, '/', 1) as namespace,
      split_part(e.service_name, '/', 2) as service, d.number as deployment, null::text as actor, null::text as staged_by
    from ${sql.identifier(table)} e
      left join organization_machine m on m.organization_id = e.organization_id and m.machine_id = e.machine_id
      left join config_deployment d on d.id = e.deployment_id and d.organization_id = e.organization_id::text`,
    sql`e.occurred_at`,
    ms(sql`e.occurred_at`),
    sql`${`${kind}:`} || e.id`,
    sql`e.organization_id = ${organizationId} and ${runtimeScope(sql`e.service_name`, filter)}`,
    filter,
  );
  const deployment = (column: "started" | "ended", detail: SQL, statuses: SQL) => branch(
    sql`select d.${sql.raw(column)} * 1000 as at, ${`${column}:`} || d.id as key, 'deployment' as kind, ${detail} as detail,
      null::text as server, d.namespace, null::text as service, d.number as deployment,
      ${column === "started" ? sql`d.admitted_by` : sql`null::text`} as actor, ${column === "started" ? stagedBy : sql`null::text`} as staged_by
    from config_deployment d`,
    sql`to_timestamp(d.${sql.raw(column)})`,
    sql`(d.${sql.raw(column)} * 1000)`,
    sql`${`${column}:`} || d.id`,
    sql`d.organization_id = ${organizationId} and d.${sql.raw(column)} is not null and d.status in ${statuses} and ${deploymentScope(filter)}`,
    filter,
  );
  const branches = [
    runtime("crash_event", "crash", sql`case when e.oom then 'oom' else coalesce('exit:' || e.exit_code, 'exit') end`),
    runtime("health_event", "health", sql`e.health`),
    deployment("started", sql`'started'`, sql`('running', 'cancelling', 'applied', 'failed', 'unknown', 'cancelled')`),
    deployment("ended", sql`d.status`, sql`('applied', 'failed', 'unknown', 'cancelled')`),
    branch(
      sql`select ${ms(sql`a.created_at`)} as at, 'staged:' || a.id as key, 'deployment' as kind,
        'staged:' || greatest(jsonb_array_length(a.keys), 1) as detail, null::text as server, n.namespace, null::text as service,
        null::bigint as deployment, a.client || ' · ' || ${VIA} as actor, null::text as staged_by
      from deploy_asks a left join config_namespace n on n.organization_id = a.organization_id::text and n.environment_id = a.environment_id`,
      sql`a.created_at`, ms(sql`a.created_at`), sql`'staged:' || a.id`,
      sql`a.organization_id = ${organizationId} and ${OWN_CHANGES} and ${deploymentScope(filter, sql`n.namespace`)}`, filter,
    ),
    branch(
      sql`select ${ms(sql`a.settled_at`)} as at, 'discarded:' || a.id as key, 'deployment' as kind,
        'discarded:' || greatest(jsonb_array_length(a.keys), 1) as detail, null::text as server, n.namespace, null::text as service,
        null::bigint as deployment, a.settled_by as actor, a.client as staged_by
      from deploy_asks a left join config_namespace n on n.organization_id = a.organization_id::text and n.environment_id = a.environment_id`,
      sql`a.settled_at`, ms(sql`a.settled_at`), sql`'discarded:' || a.id`,
      sql`a.organization_id = ${organizationId} and a.settled = 'discarded' and ${OWN_CHANGES} and ${deploymentScope(filter, sql`n.namespace`)}`, filter,
    ),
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
      branch(
        sql`select ${ms(sql`r.terminal_at`)} as at, 'removed:' || r.id as key, 'server' as kind, 'removed' as detail,
          coalesce(r.server_name, r.machine_id) as server, null::text as namespace, null::text as service, null::bigint as deployment, null::text as actor,
          null::text as staged_by
        from machine_remove_attempt r`,
        sql`r.terminal_at`, ms(sql`r.terminal_at`), sql`'removed:' || r.id`, sql`r.organization_id = ${organizationId} and r.state = 'succeeded'`, filter,
      ),
    );
  }
  const { before } = filter;
  return yield* drizzle.execute<Row>(sql`
    select * from (${sql.join(branches, sql` union all `)}) activity
    ${before === null ? sql`` : sql`where (at, key) < (${before.at}::bigint, ${before.key})`}
    order by at desc, key desc limit ${filter.limit + 1}`, "objects");
});

const DEPLOYMENT_TEXT = new Map([
  ["started", "Deployment started"],
  ["applied", "Deployment finished"],
  ["failed", "Deployment failed"],
  ["cancelled", "Deployment cancelled"],
  ["unknown", "Deployment ended, outcome unknown"],
]);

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
    case "deployment": {
      const [what, count] = detail.split(":");
      if (count !== undefined && (what === "staged" || what === "discarded")) return `${plural(Number(count), "change")} ${what}`;
      return DEPLOYMENT_TEXT.get(detail) ?? detail;
    }
    case "server":
      return detail === "joined" ? "Server joined" : "Server removed";
  }
};

/**
 * Activity for `caller`: crashes, healthcheck changes and Deployments in the Namespaces it may read with `metrics:read`,
 * and, when it names no Environment and may read Servers Organization-wide, Servers joining and leaving.
 */
export const readActivity = Effect.fn("Activity.read")(function* (caller: Caller, query: EventsQuery) {
  const lacking = refusedFor(caller, "metrics:read", "store");
  if (lacking !== null) return lacking;
  if (query.limit < 1 || query.limit > ACTIVITY_LIMIT) return refused("invalid_argument", `Ask for 1 to ${ACTIVITY_LIMIT} rows.`);
  if (query.service !== null && query.namespace === null) return refused("invalid_argument", "Name the Service's Environment too.");
  const before = query.before === null ? null : parseCursor(query.before);
  if (query.before !== null && before === null) return refused("invalid_argument", "That page cursor isn't one Activity wrote.");
  yield* settleAsks(caller.organization.id);
  const owned = yield* owners(caller.organization.id);
  const environments = yield* namespaceEnvironments(caller.organization.id);
  if (query.namespace !== null) {
    const outside = refusedFor(caller, "metrics:read", landsIn(environments.get(query.namespace) ?? null));
    if (outside !== null) return outside;
  }
  const namespaces = callerEnvironment(caller) === undefined
    ? null
    : [...environments].filter(([, environment]) => refusedFor(caller, "metrics:read", landsIn(environment)) === null).map(([namespace]) => namespace);
  const rows = yield* activityRows(caller.organization.id, {
    namespaces,
    namespace: query.namespace,
    service: query.service,
    servers: query.namespace === null && refusedFor(caller, "servers:read", "organization") === null,
    since: query.since === null ? null : query.since * 1000,
    before,
    limit: query.limit,
  });
  const places = new Map(owned.map((row) => [row.namespace, `${row.project}/${row.environment}`]));
  const shown = rows.slice(0, query.limit);
  const last = shown.at(-1);
  const answer: EventsAnswer = {
    events: shown.map((row) => ({
      at: Math.floor(Number(row.at) / 1000),
      kind: row.kind,
      text: textOf(row),
      server: row.server,
      environment: row.namespace === null ? null : places.get(row.namespace) ?? null,
      service: row.service,
      deployment: row.deployment === null ? null : Number(row.deployment),
      actor: row.actor,
      staged_by: row.staged_by,
    })),
    next: rows.length > query.limit && last !== undefined ? `${last.at}:${last.key}` : null,
  };
  return { ok: true, value: answer } satisfies StoreResult<EventsAnswer>;
});
