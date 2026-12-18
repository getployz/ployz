import "@tanstack/react-start/server-only";
import { sql } from "drizzle-orm";
import { Effect } from "effect";
import { resolveNotification } from "#/modules/notifications/notifications.server";
import { Database } from "#/server/database.server";

/** Older than this, an alert tells of an incident too late to act on, so it never sends. */
const MAX_AGE = "1 hour";
/** A row a run claimed but never finished, because the run died, is claimable again after this. */
const LEASE = "5 minutes";
const MAX_ATTEMPTS = 5;
const CLAIM_BATCH = 100;

type Claimed = { id: string; organizationId: string; incidentId: string; kind: "opened" | "resolved"; createdAt: string };

const settle = (id: string, state: "sent" | "expired" | "failed" | "pending", now: Date) => Effect.gen(function* () {
  const { drizzle } = yield* Database;
  yield* drizzle.execute(sql`
    update uptime_alert set state = ${state}, updated_at = ${now.toISOString()}::timestamptz,
      attempts = case when ${state} = 'pending' then attempts - 1 else attempts end,
      sent_at = case when ${state} = 'sent' then ${now.toISOString()}::timestamptz end
    where id = ${id} and state = 'sending'`);
});

/** Cloud no longer knows which Environment a check watches, so it can't name or link an alert: each one ends unsent. */
const sendOne = Effect.fn("Uptime.sendAlert")(function* (row: Claimed, now: Date) {
  if (row.kind === "resolved") yield* resolveNotification(row.organizationId, `uptime:${row.incidentId}`, now);
  return yield* settle(row.id, "expired", now);
});

/**
 * `send-uptime-alerts`: expire alerts older than an hour, claim the rest, and end each one. A claim moves a row to
 * `sending`, so two runs never end one alert twice.
 */
export const sendUptimeAlerts = Effect.fn("Uptime.sendAlerts")(function* (now: Date) {
  const database = yield* Database;
  const { drizzle } = database;
  const at = now.toISOString();
  yield* database.transaction(Effect.gen(function* () {
    const tx = yield* Database;
    const expired = yield* tx.drizzle.execute<{ organizationId: string; incidentId: string; kind: "opened" | "resolved" }>(sql`
      update uptime_alert set state = 'expired', updated_at = ${at}::timestamptz
      where state in ('pending', 'sending') and created_at < ${at}::timestamptz - ${MAX_AGE}::interval
      returning organization_id as "organizationId", incident_id as "incidentId", kind`, "objects");
    for (const row of expired) {
      if (row.kind === "resolved") {
        yield* resolveNotification(row.organizationId, `uptime:${row.incidentId}`, now);
      }
    }
  }));
  const claimed = yield* drizzle.execute<Claimed>(sql`
    update uptime_alert set state = 'sending', attempts = attempts + 1, updated_at = ${at}::timestamptz
    where id in (
      select id from uptime_alert
      where (state = 'pending' or (state = 'sending' and updated_at < ${at}::timestamptz - ${LEASE}::interval))
        and attempts < ${MAX_ATTEMPTS}
      order by created_at
      limit ${CLAIM_BATCH}
      for update skip locked)
    returning id, organization_id as "organizationId", incident_id as "incidentId", kind, created_at::text as "createdAt"`, "objects");
  const ordered = [...claimed].sort((a, b) =>
    a.createdAt.localeCompare(b.createdAt) || (a.kind === b.kind ? 0 : a.kind === "opened" ? -1 : 1));
  yield* Effect.forEach(ordered, (row) => sendOne(row, now).pipe(
    Effect.catchCause((cause) => Effect.logWarning("An uptime alert didn't queue; a later run retries it.", { id: row.id, cause })),
  ));
  return ordered.length;
});
