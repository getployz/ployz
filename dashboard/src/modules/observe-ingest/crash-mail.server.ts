import "@tanstack/react-start/server-only";
import { sql } from "drizzle-orm";
import { Effect } from "effect";
/** The name in the Engine's `namespace/name`. */
const runtimeName = (qualified: string) => qualified.slice(qualified.indexOf("/") + 1);

/** The Namespace in the Engine's `namespace/name`, or "" when it has none. */
const namespaceOf = (qualified: string) => qualified.slice(0, Math.max(qualified.indexOf("/"), 0));
import { environmentOf } from "#/modules/places/places";
import { crashMail, type CrashPlace } from "#/modules/observe-ingest/crash-mail";
import {
  emitNotification,
  findActiveNotification,
  findLatestNotificationResolution,
} from "#/modules/notifications/notifications.server";
import { queueOrganizationMail } from "#/modules/notifications/recipients.server";
import { PRUNE_BATCH_ROWS } from "#/modules/inngest/prune";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";

const MAIL_GAP_MS = 3_600_000;
const RETAIN = "30 days";

export type CrashClaim =
  | { readonly kind: "none" }
  | { readonly kind: "wait"; readonly until: string }
  | { readonly kind: "mailed"; readonly count: number };

type Unmailed = {
  id: string; machineId: string; serviceName: string; exitCode: number | null; oom: boolean; occurredMs: number;
};

const loadContext = Effect.fn("CrashMail.context")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.execute<{ organizationName: string; organizationSlug: string }>(sql`
    select name as "organizationName", slug as "organizationSlug" from organization where id = ${organizationId}`, "objects");
  return row ?? null;
});

const crashEnded = (exitCode: number | null, oom: boolean) =>
  oom ? "ran out of memory" : exitCode === null ? "exited" : `exited with code ${exitCode}`;

export const claimCrashMail = Effect.fn("CrashMail.claim")(function* (
  organizationId: string,
  serviceId: string,
  now: Date,
  serverNames: ReadonlyMap<string, string>,
) {
  const database = yield* Database;
  return yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const unmailed = yield* drizzle.execute<Unmailed>(sql`
      select id, machine_id as "machineId", service_name as "serviceName", exit_code::float8 as "exitCode", oom,
             (extract(epoch from occurred_at) * 1000)::float8 as "occurredMs"
      from crash_event
      where organization_id = ${organizationId} and service_id = ${serviceId} and mailed_at is null
      order by received_at, id
      for update`, "objects");
    const [first] = unmailed;
    if (first === undefined) return { kind: "none" } satisfies CrashClaim;
    const last = unmailed.reduce((latest, row) => row.occurredMs >= latest.occurredMs ? row : latest, first);

    const context = yield* loadContext(organizationId);
    const environment = context === null ? null : environmentOf(namespaceOf(last.serviceName));
    const placed = environment === null ? null : { project: environment.project, environment: environment.environment, serviceId };
    const serviceName = runtimeName(last.serviceName);
    const serverName = serverNames.get(last.machineId) ?? last.machineId.slice(0, 12);

    if (context !== null) {
      const dedupeKey = `crash:${serviceId}`;
      const active = yield* findActiveNotification(organizationId, dedupeKey, now);
      const latestResolvedAt = yield* findLatestNotificationResolution(organizationId, dedupeKey, now);
      const resolvedBeforeMs = latestResolvedAt?.getTime() ?? null;
      const freshCrashes = resolvedBeforeMs === null
        ? unmailed
        : unmailed.filter((row) => row.occurredMs > resolvedBeforeMs);
      const [firstFresh] = freshCrashes;
      if (firstFresh !== undefined) {
        const lastFresh = freshCrashes.reduce((latest, row) => row.occurredMs >= latest.occurredMs ? row : latest, firstFresh);
        let episodeCount = freshCrashes.length;
        if (active !== null) {
          const [counted] = yield* drizzle.execute<{ total: number }>(sql`
            select count(*)::int as total from crash_event
            where organization_id = ${organizationId}
              and service_id = ${serviceId}
              and (mailed_at is null or mailed_at >= ${active.createdAt.toISOString()}::timestamptz)
              ${latestResolvedAt !== null ? sql`and occurred_at > ${latestResolvedAt.toISOString()}::timestamptz` : sql``}
          `, "objects");
          episodeCount = Math.max(counted?.total ?? freshCrashes.length, freshCrashes.length);
        }
        const autoResolveMs = Math.max(lastFresh.occurredMs + MAIL_GAP_MS, active?.autoResolveAt?.getTime() ?? 0);
        const unchanged = active !== null
          && active.count === episodeCount
          && active.autoResolveAt?.getTime() === autoResolveMs;
        if (!unchanged) {
          const freshServerName = serverNames.get(lastFresh.machineId) ?? lastFresh.machineId.slice(0, 12);
          const ended = crashEnded(lastFresh.exitCode, lastFresh.oom);
          const title = episodeCount === 1 ? `${serviceName} crashed` : `${serviceName} crashed ${episodeCount} times`;
          const body = placed !== null
            ? `${placed.project} / ${placed.environment} · Replica on ${freshServerName} ${ended}.`
            : `Replica on ${freshServerName} ${ended}.`;
          const target = placed !== null
            ? {
                kind: "service" as const,
                organizationSlug: context.organizationSlug,
                project: placed.project,
                environment: placed.environment,
                serviceId: placed.serviceId,
                tab: "logs" as const,
              }
            : {
                kind: "server" as const,
                organizationSlug: context.organizationSlug,
                machineId: lastFresh.machineId,
              };
          yield* emitNotification({
            organizationId,
            kind: "crash",
            dedupeKey,
            severity: "destructive",
            title,
            body,
            target,
            resourceKind: "service",
            resourceId: serviceId,
            count: episodeCount,
            countMode: "replace",
            autoResolveAt: new Date(autoResolveMs),
            now,
          });
        }
      }
    }

    const [mailed] = yield* drizzle.execute<{ ms: number | null }>(sql`
      select (extract(epoch from max(mailed_at)) * 1000)::float8 as ms from crash_event
      where organization_id = ${organizationId} and service_id = ${serviceId}`, "objects");
    const lastMailed = mailed?.ms ?? null;
    if (lastMailed !== null && now.getTime() - lastMailed < MAIL_GAP_MS) {
      return { kind: "wait", until: new Date(lastMailed + MAIL_GAP_MS).toISOString() } satisfies CrashClaim;
    }

    if (context !== null) {
      const place: CrashPlace | null = placed === null ? null : { project: placed.project, environment: placed.environment, serviceId: placed.serviceId };
      const config = yield* AppConfig;
      yield* queueOrganizationMail({
        organizationId,
        type: "crash",
        key: `crash:${first.id}`,
        content: crashMail({
          organization: { name: context.organizationName, slug: context.organizationSlug },
          service: serviceName,
          place,
          count: unmailed.length,
          last: {
            server: { machineId: last.machineId, name: serverName },
            exitCode: last.exitCode, oom: last.oom, at: new Date(last.occurredMs),
          },
          origin: config.app.url.origin,
        }),
      });
    }
    const ids = unmailed.map(({ id }) => id);
    yield* drizzle.execute(sql`
      update crash_event set mailed_at = ${now.toISOString()}::timestamptz
      where id in (${sql.join(ids.map((id) => sql`${id}::uuid`), sql`, `)})`);
    return { kind: "mailed", count: unmailed.length } satisfies CrashClaim;
  }));
});

export const pruneCrashEvents = Effect.fn("CrashMail.prune")(function* (now: Date) {
  const { drizzle } = yield* Database;
  const deleted = yield* drizzle.execute<{ id: string }>(sql`
    delete from crash_event where id in (
      select id from crash_event
      where occurred_at < ${now.toISOString()}::timestamptz - ${RETAIN}::interval
        and (mailed_at is null or mailed_at <= ${new Date(now.getTime() - MAIL_GAP_MS).toISOString()}::timestamptz)
      limit ${PRUNE_BATCH_ROWS})
    returning id`, "objects");
  return deleted.length;
});

export const pruneHealthEvents = Effect.fn("CrashMail.pruneHealth")(function* (now: Date) {
  const { drizzle } = yield* Database;
  const deleted = yield* drizzle.execute<{ id: string }>(sql`
    delete from health_event where id in (
      select id from health_event
      where occurred_at < ${now.toISOString()}::timestamptz - ${RETAIN}::interval
      limit ${PRUNE_BATCH_ROWS})
    returning id`, "objects");
  return deleted.length;
});
