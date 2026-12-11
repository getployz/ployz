import "@tanstack/react-start/server-only";
import { sql } from "drizzle-orm";
import { Effect } from "effect";
import { sendInngestEvent } from "#/modules/inngest/client";
import { incidentMail, isIncidentMailType } from "#/modules/notifications/incident-mail";
import type { NotificationTarget } from "#/modules/notifications/notification-types";
import { notificationOpened } from "#/modules/notifications/notifications.events";
import { findLatestNotificationResolution } from "#/modules/notifications/notifications.server";
import { queueOrganizationMail } from "#/modules/notifications/recipients.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";

/** An incident that reopens within this long of resolving updates the Inbox but sends no second email. */
export const INCIDENT_MAIL_GAP_MS = 60 * 60_000;

/** Ask for the email of a row that just opened. A failed ask is logged: the Inbox row stands either way. */
export const announceOpenedIncident = Effect.fn("Notifications.announceOpened")(function* (notificationId: string) {
  yield* sendInngestEvent(notificationOpened.create({ notificationId })).pipe(
    Effect.catchCause((cause) => Effect.logWarning("Cannot ask for an incident's email.", { notificationId, cause })),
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

/**
 * Email the members about an incident row that is still active, unless the same incident resolved within
 * `INCIDENT_MAIL_GAP_MS`. Returns how many members it queued for.
 */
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
  const resolvedAt = yield* findLatestNotificationResolution(row.organizationId, row.dedupeKey, now);
  if (resolvedAt !== null && now.getTime() - resolvedAt.getTime() < INCIDENT_MAIL_GAP_MS) return 0;
  const config = yield* AppConfig;
  return yield* queueOrganizationMail({
    organizationId: row.organizationId,
    type: row.kind,
    key: `notification:${notificationId}`,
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
