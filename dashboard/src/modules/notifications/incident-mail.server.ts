import "@tanstack/react-start/server-only";
import { sql } from "drizzle-orm";
import { Effect } from "effect";
import { sendInngestEvent } from "#/modules/inngest/client";
import { incidentMail, isIncidentMailType } from "#/modules/notifications/incident-mail";
import type { NotificationTarget } from "#/modules/notifications/notification-types";
import { notificationOpened } from "#/modules/notifications/notifications.events";
import { queueOrganizationMail } from "#/modules/notifications/recipients.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";

/** One incident's email per window: a resource that flaps, or opens again soon after resolving, mails at most once in each. */
export const INCIDENT_MAIL_WINDOW_MS = 60 * 60_000;
const ANNOUNCE_TIMEOUT = "10 seconds";

/** A runtime record writes uninterruptibly, so a stalled send must not hold the Organization's writer. */
export const announceOpenedIncidents = Effect.fn("Notifications.announceOpened")(function* (notificationIds: readonly string[]) {
  if (notificationIds.length === 0) return;
  yield* sendInngestEvent(notificationIds.map((notificationId) => notificationOpened.create({ notificationId }))).pipe(
    Effect.timeoutOrElse({ duration: ANNOUNCE_TIMEOUT, orElse: () => Effect.fail(new Error("Asking for an incident's email timed out")) }),
    Effect.interruptible,
    Effect.catchCause((cause) => Effect.logWarning("Cannot ask for an incident's email.", { notificationIds, cause })),
  );
});

type OpenedRow = {
  readonly organizationId: string;
  readonly organizationName: string;
  readonly organizationSlug: string;
  readonly kind: string;
  readonly dedupeKey: string;
  readonly title: string;
  readonly body: string;
  readonly target: NotificationTarget | null;
};

export const mailOpenedIncident = Effect.fn("Notifications.mailOpenedIncident")(function* (notificationId: string, now: Date) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.execute<OpenedRow>(sql`
    select n.organization_id as "organizationId", o.name as "organizationName", o.slug as "organizationSlug",
      n.kind, n.dedupe_key as "dedupeKey", n.title, n.body, n.target
    from notification n
    join organization o on o.id = n.organization_id
    where n.id = ${notificationId}::uuid and n.status = 'active'
  `, "objects");
  if (row === undefined || row.target === null || !isIncidentMailType(row.kind)) return 0;
  const config = yield* AppConfig;
  return yield* queueOrganizationMail({
    organizationId: row.organizationId,
    type: row.kind,
    key: `incident:${row.dedupeKey}:${Math.floor(now.getTime() / INCIDENT_MAIL_WINDOW_MS)}`,
    content: incidentMail({
      type: row.kind,
      organization: { name: row.organizationName, slug: row.organizationSlug },
      title: row.title,
      body: row.body,
      target: row.target,
      origin: config.app.url.origin,
    }),
  });
});
