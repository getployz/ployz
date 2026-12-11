import "@tanstack/react-start/server-only";
import { and, eq, sql, type SQL } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { Uuid } from "#/lib/schema";
import type { Actor } from "#/modules/identity/actor";
import {
  highestSeverity,
  NOTIFICATION_TYPE_IDS,
  type InboxNotificationItem,
  type InboxNotificationsFeed,
  type ListInboxNotificationsInput,
  type MarkAllNotificationsReadInput,
  type NotificationResourceKind,
  type NotificationSeverity,
  type NotificationStatus,
  type NotificationTarget,
  type NotificationType,
} from "#/modules/notifications/notification-types";
import { notificationPreference } from "#/modules/notifications/tables";
import { member, organization } from "#/modules/organization/tables";
import { Database } from "#/server/database.server";
import { NotFound, Validation } from "#/server/public-error";

const ACTIVE_LIST_LIMIT = 50;
const RESOLVED_LIST_LIMIT = 25;

export type EmitNotificationInput = {
  readonly organizationId: string;
  readonly kind: NotificationType;
  readonly dedupeKey: string;
  readonly severity: NotificationSeverity;
  readonly title: string;
  readonly body: string;
  readonly target: NotificationTarget | null;
  readonly resourceKind?: NotificationResourceKind | null;
  readonly resourceId?: string | null;
  readonly count?: number;
  readonly countMode?: "add" | "replace" | "keep";
  readonly autoResolveAt?: Date | null;
  readonly now?: Date;
};

export type EmittedNotification = {
  readonly id: string;
  readonly count: number;
  readonly createdAt: Date;
  /** This emit inserted the row rather than updating an active one. */
  readonly opened: boolean;
};

const isUuid = Schema.is(Uuid);

const uuidListSql = (ids: readonly string[]): SQL =>
  sql.join(ids.map((id) => sql`${id}::uuid`), sql`, `);

const textListSql = (values: readonly string[]): SQL =>
  sql.join(values.map((value) => sql`${value}`), sql`, `);

const orgFilterSql = (orgIds: readonly string[]): SQL =>
  orgIds.length === 1
    ? sql`n.organization_id = ${orgIds[0]}::uuid`
    : sql`n.organization_id in (${uuidListSql(orgIds)})`;

/**
 * Emit or update an active notification deduplicated on `(organizationId, dedupeKey)`.
 * Any active row whose `auto_resolve_at` has already passed is resolved first so a fresh incident starts cleanly.
 */
export const emitNotification = Effect.fn("Notifications.emit")(function* (input: EmitNotificationInput) {
  const { drizzle } = yield* Database;
  const now = input.now ?? new Date();
  const at = now.toISOString();
  const initialCount = input.count ?? 1;
  const countMode = input.countMode ?? "add";
  const countUpdateSql = countMode === "replace"
    ? sql`excluded.count`
    : countMode === "keep"
      ? sql`notification.count`
      : sql`notification.count + excluded.count`;
  const targetJson = input.target === null ? null : JSON.stringify(input.target);
  const autoResolveAt = input.autoResolveAt ? input.autoResolveAt.toISOString() : null;
  const resourceKind = input.resourceKind ?? null;
  const resourceId = input.resourceId ?? null;

  yield* drizzle.execute(sql`
    update notification
    set status = 'resolved', resolved_at = auto_resolve_at, updated_at = auto_resolve_at
    where organization_id = ${input.organizationId}::uuid
      and dedupe_key = ${input.dedupeKey}
      and status = 'active'
      and auto_resolve_at is not null
      and auto_resolve_at <= ${at}::timestamptz
  `);

  const [row] = yield* drizzle.execute<{ id: string; count: number; createdAt: string; opened: boolean }>(sql`
    insert into notification (
      organization_id, kind, dedupe_key, severity, status, title, body, target,
      resource_kind, resource_id, count, auto_resolve_at, created_at, updated_at
    )
    values (
      ${input.organizationId}::uuid, ${input.kind}, ${input.dedupeKey}, ${input.severity}, 'active',
      ${input.title}, ${input.body}, ${targetJson}::jsonb,
      ${resourceKind}, ${resourceId}, ${initialCount}, ${autoResolveAt}::timestamptz,
      ${at}::timestamptz, ${at}::timestamptz
    )
    on conflict (organization_id, dedupe_key) where status = 'active'
    do update set
      severity = excluded.severity,
      title = excluded.title,
      body = excluded.body,
      target = excluded.target,
      resource_kind = excluded.resource_kind,
      resource_id = excluded.resource_id,
      count = ${countUpdateSql},
      auto_resolve_at = excluded.auto_resolve_at,
      updated_at = excluded.updated_at
    returning id, count, created_at::text as "createdAt", (xmax = 0) as "opened"
  `, "objects");

  if (row === undefined) {
    return yield* Effect.die(new Error("Notification upsert returned no row."));
  }
  return { id: row.id, count: row.count, createdAt: new Date(row.createdAt), opened: row.opened } satisfies EmittedNotification;
});

/** Read the currently active (unexpired) notification for `(organizationId, dedupeKey)`, or null. */
export const findActiveNotification = Effect.fn("Notifications.findActive")(function* (
  organizationId: string,
  dedupeKey: string,
  now = new Date(),
) {
  const { drizzle } = yield* Database;
  const at = now.toISOString();
  const [row] = yield* drizzle.execute<{ id: string; count: number; createdAt: string; autoResolveAt: string | null }>(sql`
    select id, count, created_at::text as "createdAt", auto_resolve_at::text as "autoResolveAt"
    from notification
    where organization_id = ${organizationId}::uuid
      and dedupe_key = ${dedupeKey}
      and status = 'active'
      and (auto_resolve_at is null or auto_resolve_at > ${at}::timestamptz)
    limit 1
  `, "objects");
  return row === undefined
    ? null
    : {
        id: row.id,
        count: row.count,
        createdAt: new Date(row.createdAt),
        autoResolveAt: row.autoResolveAt === null ? null : new Date(row.autoResolveAt),
      };
});

/** Return the latest resolution time (explicit or elapsed `auto_resolve_at`) for `(organizationId, dedupeKey)`, or null. */
export const findLatestNotificationResolution = Effect.fn("Notifications.latestResolution")(function* (
  organizationId: string,
  dedupeKey: string,
  now = new Date(),
) {
  const { drizzle } = yield* Database;
  const at = now.toISOString();
  const [row] = yield* drizzle.execute<{ resolvedAt: string | null }>(sql`
    select max(
      case
        when status = 'resolved' then coalesce(resolved_at, updated_at)
        when status = 'active' and auto_resolve_at is not null and auto_resolve_at <= ${at}::timestamptz then auto_resolve_at
      end
    )::text as "resolvedAt"
    from notification
    where organization_id = ${organizationId}::uuid
      and dedupe_key = ${dedupeKey}
  `, "objects");
  return row?.resolvedAt ? new Date(row.resolvedAt) : null;
});

export type ActiveNotificationSummary = {
  readonly dedupeKey: string;
  readonly severity: NotificationSeverity;
  readonly title: string;
  readonly body: string;
};

export const listActiveNotificationsByKind = Effect.fn("Notifications.listActiveByKind")(function* (
  organizationId: string,
  kind: NotificationType,
  now = new Date(),
) {
  const { drizzle } = yield* Database;
  const at = now.toISOString();
  const rows = yield* drizzle.execute<ActiveNotificationSummary>(sql`
    select dedupe_key as "dedupeKey", severity, title, body
    from notification
    where organization_id = ${organizationId}::uuid
      and status = 'active'
      and kind = ${kind}
      and (auto_resolve_at is null or auto_resolve_at > ${at}::timestamptz)
  `, "objects");
  return new Map(rows.map((row) => [row.dedupeKey, row]));
});

export const resolveNotificationIfActive = Effect.fn("Notifications.resolveIfActive")(function* (
  organizationId: string,
  dedupeKey: string,
  now = new Date(),
) {
  const active = yield* findActiveNotification(organizationId, dedupeKey, now);
  if (active === null) return 0;
  const { drizzle } = yield* Database;
  const at = now.toISOString();
  const rows = yield* drizzle.execute<{ id: string }>(sql`
    update notification
    set status = 'resolved', resolved_at = ${at}::timestamptz, updated_at = ${at}::timestamptz
    where id = ${active.id}::uuid
      and status = 'active'
    returning id
  `, "objects");
  return rows.length;
});

/** Auto-resolve the active notification matching `(organizationId, dedupeKey)`. Idempotent. */
export const resolveNotification = Effect.fn("Notifications.resolve")(function* (
  organizationId: string,
  dedupeKey: string,
  now = new Date(),
) {
  const { drizzle } = yield* Database;
  const at = now.toISOString();
  const rows = yield* drizzle.execute<{ id: string }>(sql`
    update notification
    set status = 'resolved', resolved_at = ${at}::timestamptz, updated_at = ${at}::timestamptz
    where organization_id = ${organizationId}::uuid
      and dedupe_key = ${dedupeKey}
      and status = 'active'
    returning id
  `, "objects");
  return rows.length;
});

/** Resolve active notifications whose `dedupe_key` equals `prefix` or starts with `${prefix}:`. */
export const resolveNotificationsByPrefix = Effect.fn("Notifications.resolveByPrefix")(function* (
  organizationId: string,
  prefix: string,
  now = new Date(),
) {
  const { drizzle } = yield* Database;
  const at = now.toISOString();
  const colonPrefix = `${prefix}:`;
  const rows = yield* drizzle.execute<{ id: string }>(sql`
    update notification
    set status = 'resolved', resolved_at = ${at}::timestamptz, updated_at = ${at}::timestamptz
    where organization_id = ${organizationId}::uuid
      and status = 'active'
      and (dedupe_key = ${prefix} or starts_with(dedupe_key, ${colonPrefix}))
    returning id
  `, "objects");
  return rows.length;
});

export const resolveByResource = Effect.fn("Notifications.resolveByResource")(function* (
  organizationId: string,
  resourceKind: NotificationResourceKind,
  resourceId: string,
  options: { readonly kinds?: readonly NotificationType[]; readonly now?: Date } = {},
) {
  const { drizzle } = yield* Database;
  const at = (options.now ?? new Date()).toISOString();
  const kindFilter = options.kinds && options.kinds.length > 0
    ? sql`and kind in (${textListSql(options.kinds)})`
    : sql``;
  const rows = yield* drizzle.execute<{ id: string }>(sql`
    update notification
    set status = 'resolved', resolved_at = ${at}::timestamptz, updated_at = ${at}::timestamptz
    where organization_id = ${organizationId}::uuid
      and resource_kind = ${resourceKind}
      and resource_id = ${resourceId}
      and status = 'active'
      ${kindFilter}
    returning id
  `, "objects");
  return rows.length;
});

export const resolveByResourceKind = Effect.fn("Notifications.resolveByResourceKind")(function* (
  organizationId: string,
  resourceKind: NotificationResourceKind,
  now = new Date(),
) {
  const { drizzle } = yield* Database;
  const at = now.toISOString();
  const rows = yield* drizzle.execute<{ id: string }>(sql`
    update notification
    set status = 'resolved', resolved_at = ${at}::timestamptz, updated_at = ${at}::timestamptz
    where organization_id = ${organizationId}::uuid
      and resource_kind = ${resourceKind}
      and status = 'active'
    returning id
  `, "objects");
  return rows.length;
});

/** Resolve an active notification manually as an organization member, recording `resolved_by_user_id`. */
export const manualResolveNotification = Effect.fn("Notifications.manualResolve")(function* (
  actor: Actor,
  notificationId: string,
  now = new Date(),
) {
  if (!isUuid(notificationId)) {
    return yield* new NotFound({ message: "Notification not found." });
  }
  const { drizzle } = yield* Database;
  const [found] = yield* drizzle.execute<{ id: string; status: NotificationStatus }>(sql`
    select n.id, n.status
    from notification n
    join member m on m.organization_id = n.organization_id and m.user_id = ${actor.userId}::uuid
    where n.id = ${notificationId}::uuid
    limit 1
  `, "objects");
  if (found === undefined) {
    return yield* new NotFound({ message: "Notification not found." });
  }
  const at = now.toISOString();
  yield* drizzle.execute(sql`
    update notification
    set status = 'resolved',
        resolved_at = ${at}::timestamptz,
        resolved_by_user_id = ${actor.userId}::uuid,
        updated_at = ${at}::timestamptz
    where id = ${notificationId}::uuid
      and status = 'active'
  `);
  return { id: found.id, status: "resolved" as const };
});

export const sweepExpiredNotifications = Effect.fn("Notifications.sweepExpired")(function* (now = new Date()) {
  const { drizzle } = yield* Database;
  const at = now.toISOString();
  const rows = yield* drizzle.execute<{ id: string }>(sql`
    update notification
    set status = 'resolved',
        resolved_at = auto_resolve_at,
        updated_at = ${at}::timestamptz
    where status = 'active'
      and auto_resolve_at is not null
      and auto_resolve_at <= ${at}::timestamptz
    returning id
  `, "objects");
  return rows.length;
});

type ScopeOrg = { readonly id: string; readonly slug: string; readonly name: string };

const resolveScopeOrganizations = Effect.fn("Notifications.resolveScopeOrgs")(function* (
  actor: Actor,
  input: { readonly scope: "organization" | "all"; readonly organizationSlug?: string },
) {
  const { drizzle } = yield* Database;
  if (input.scope === "organization") {
    if (input.organizationSlug === undefined) {
      return yield* new Validation({ message: "organizationSlug is required for organization scope." });
    }
    const rows = yield* drizzle
      .select({ id: organization.id, slug: organization.slug, name: organization.name })
      .from(organization)
      .innerJoin(member, and(eq(member.organizationId, organization.id), eq(member.userId, actor.userId)))
      .where(eq(organization.slug, input.organizationSlug))
      .limit(1);
    if (rows.length === 0) {
      return yield* new NotFound({ message: "Organization not found." });
    }
    return rows;
  }
  return yield* drizzle
    .select({ id: organization.id, slug: organization.slug, name: organization.name })
    .from(organization)
    .innerJoin(member, and(eq(member.organizationId, organization.id), eq(member.userId, actor.userId)));
});

const enabledInAppKinds = Effect.fn("Notifications.enabledInAppKinds")(function* (userId: string) {
  const { drizzle } = yield* Database;
  const muted = yield* drizzle
    .select({ type: notificationPreference.type })
    .from(notificationPreference)
    .where(and(eq(notificationPreference.userId, userId), eq(notificationPreference.inApp, false)));
  const mutedSet = new Set(muted.map((row) => row.type));
  return NOTIFICATION_TYPE_IDS.filter((type) => !mutedSet.has(type));
});

type NotificationQueryRow = {
  id: string;
  organizationId: string;
  kind: NotificationType;
  severity: NotificationSeverity;
  status: NotificationStatus;
  title: string;
  body: string;
  target: NotificationTarget | null;
  count: number;
  autoResolveAt: string | null;
  resolvedAt: string | null;
  resolvedByName: string | null;
  readAt: string | null;
  createdAt: string;
  updatedAt: string;
};

const toIso = (value: string) => new Date(value).toISOString();

const mapRow = (
  row: NotificationQueryRow,
  orgById: ReadonlyMap<string, ScopeOrg>,
  expiredAt: Date | null,
): InboxNotificationItem => {
  const org = orgById.get(row.organizationId);
  const resolvedAt = expiredAt !== null
    ? expiredAt.toISOString()
    : row.resolvedAt === null
      ? null
      : toIso(row.resolvedAt);
  return {
    id: row.id,
    organizationId: row.organizationId,
    organizationSlug: org?.slug ?? "",
    organizationName: org?.name ?? "",
    kind: row.kind,
    severity: row.severity,
    status: expiredAt !== null ? "resolved" : row.status,
    title: row.title,
    body: row.body,
    target: row.target,
    count: row.count,
    isRead: row.readAt !== null,
    resolvedAt,
    resolvedByName: row.resolvedByName,
    createdAt: toIso(row.createdAt),
    updatedAt: toIso(row.updatedAt),
  };
};

export function buildInboxQuery(
  userId: string,
  orgIds: readonly string[],
  enabledKinds: readonly NotificationType[],
  status: NotificationStatus,
  limit: number,
): SQL {
  return sql`
    select
      n.id,
      n.organization_id as "organizationId",
      n.kind,
      n.severity,
      n.status,
      n.title,
      n.body,
      n.target,
      n.count,
      n.auto_resolve_at::text as "autoResolveAt",
      n.resolved_at::text as "resolvedAt",
      (select u.name from "user" u where u.id = n.resolved_by_user_id) as "resolvedByName",
      r.read_at::text as "readAt",
      n.created_at::text as "createdAt",
      n.updated_at::text as "updatedAt"
    from notification n
    left join lateral (
      select r.read_at, r.dismissed_at
      from notification_receipt r
      where r.notification_id = n.id and r.user_id = ${userId}::uuid
      limit 1
    ) r on true
    where ${orgFilterSql(orgIds)}
      and n.status = ${status}
      and n.kind in (${textListSql(enabledKinds)})
      and r.dismissed_at is null
    order by n.updated_at desc nulls last
    limit ${limit}
  `;
}

export function buildInboxUnreadSummaryQuery(
  userId: string,
  orgIds: readonly string[],
  enabledKinds: readonly NotificationType[],
  now: Date,
): SQL {
  const at = now.toISOString();
  if (orgIds.length === 1) {
    return sql`
      select
        count(*)::int as "unreadCount",
        coalesce(bool_or(n.severity = 'destructive'), false) as "hasDestructive",
        coalesce(bool_or(n.severity = 'warning'), false) as "hasWarning",
        coalesce(bool_or(n.severity = 'info'), false) as "hasInfo"
      from notification n
      left join notification_receipt r
        on r.notification_id = n.id and r.user_id = ${userId}::uuid
      where n.organization_id = ${orgIds[0]}::uuid
        and n.status = 'active'
        and n.kind in (${textListSql(enabledKinds)})
        and (n.auto_resolve_at is null or n.auto_resolve_at > ${at}::timestamptz)
        and r.dismissed_at is null
        and r.read_at is null
    `;
  }
  return sql`
    select
      coalesce(sum(s."unreadCount"), 0)::int as "unreadCount",
      coalesce(bool_or(s."hasDestructive"), false) as "hasDestructive",
      coalesce(bool_or(s."hasWarning"), false) as "hasWarning",
      coalesce(bool_or(s."hasInfo"), false) as "hasInfo"
    from unnest(array[${uuidListSql(orgIds)}]) as scope(organization_id)
    cross join lateral (
      select
        count(*)::int as "unreadCount",
        bool_or(n.severity = 'destructive') as "hasDestructive",
        bool_or(n.severity = 'warning') as "hasWarning",
        bool_or(n.severity = 'info') as "hasInfo"
      from notification n
      left join notification_receipt r
        on r.notification_id = n.id and r.user_id = ${userId}::uuid
      where n.organization_id = scope.organization_id
        and n.status = 'active'
        and n.kind in (${textListSql(enabledKinds)})
        and (n.auto_resolve_at is null or n.auto_resolve_at > ${at}::timestamptz)
        and r.dismissed_at is null
        and r.read_at is null
    ) s
  `;
}

/**
 * List Active and Resolved notifications for the signed-in user in either the current Organization or across All
 * organizations they belong to. Respects per-user `in_app` preferences, per-user read receipts, and query-time
 * `auto_resolve_at` expiry.
 */
export const listInboxNotifications = Effect.fn("Notifications.listInbox")(function* (
  actor: Actor,
  input: ListInboxNotificationsInput,
  now = new Date(),
) {
  const orgs = yield* resolveScopeOrganizations(actor, input);
  const enabledKinds = yield* enabledInAppKinds(actor.userId);
  if (orgs.length === 0 || enabledKinds.length === 0) {
    return { active: [], resolved: [], unreadActiveCount: 0, highestUnreadSeverity: null } satisfies InboxNotificationsFeed;
  }
  const orgIds = orgs.map((org) => org.id);
  const orgById = new Map(orgs.map((org) => [org.id, org]));
  const { drizzle } = yield* Database;

  const [rawActive, rawResolved] = yield* Effect.all([
    drizzle.execute<NotificationQueryRow>(buildInboxQuery(actor.userId, orgIds, enabledKinds, "active", ACTIVE_LIST_LIMIT), "objects"),
    drizzle.execute<NotificationQueryRow>(buildInboxQuery(actor.userId, orgIds, enabledKinds, "resolved", RESOLVED_LIST_LIMIT), "objects"),
  ], { concurrency: "unbounded" });

  const active: InboxNotificationItem[] = [];
  const expiredAsResolved: InboxNotificationItem[] = [];
  const nowMs = now.getTime();
  for (const row of rawActive) {
    const autoResolve = row.autoResolveAt === null ? null : new Date(row.autoResolveAt);
    if (autoResolve !== null && autoResolve.getTime() <= nowMs) {
      expiredAsResolved.push(mapRow(row, orgById, autoResolve));
    } else {
      active.push(mapRow(row, orgById, null));
    }
  }

  const resolved = [...expiredAsResolved, ...rawResolved.map((row) => mapRow(row, orgById, null))]
    .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt))
    .slice(0, RESOLVED_LIST_LIMIT);

  let unreadActiveCount = active.filter((item) => !item.isRead).length;
  let highestUnreadSeverity = highestSeverity(active);

  if (rawActive.length === ACTIVE_LIST_LIMIT) {
    const [summary] = yield* drizzle.execute<{
      unreadCount: number;
      hasDestructive: boolean;
      hasWarning: boolean;
      hasInfo: boolean;
    }>(buildInboxUnreadSummaryQuery(actor.userId, orgIds, enabledKinds, now), "objects");
    if (summary !== undefined) {
      unreadActiveCount = summary.unreadCount;
      highestUnreadSeverity = summary.hasDestructive
        ? "destructive"
        : summary.hasWarning
          ? "warning"
          : summary.hasInfo
            ? "info"
            : null;
    }
  }

  return { active, resolved, unreadActiveCount, highestUnreadSeverity } satisfies InboxNotificationsFeed;
});

/** Mark one notification read for the signed-in user. Idempotent. */
export const markRead = Effect.fn("Notifications.markRead")(function* (
  actor: Actor,
  notificationId: string,
  now = new Date(),
) {
  if (!isUuid(notificationId)) {
    return yield* new NotFound({ message: "Notification not found." });
  }
  const { drizzle } = yield* Database;
  const [found] = yield* drizzle.execute<{ id: string }>(sql`
    select n.id
    from notification n
    join member m on m.organization_id = n.organization_id and m.user_id = ${actor.userId}::uuid
    where n.id = ${notificationId}::uuid
    limit 1
  `, "objects");
  if (found === undefined) {
    return yield* new NotFound({ message: "Notification not found." });
  }
  const at = now.toISOString();
  yield* drizzle.execute(sql`
    insert into notification_receipt (notification_id, user_id, read_at)
    values (${notificationId}::uuid, ${actor.userId}::uuid, ${at}::timestamptz)
    on conflict (notification_id, user_id)
    do update set read_at = coalesce(notification_receipt.read_at, excluded.read_at)
  `);
  return { id: found.id, isRead: true as const };
});

/** Mark every unread active notification in scope as read for the signed-in user. Idempotent. */
export const markAllRead = Effect.fn("Notifications.markAllRead")(function* (
  actor: Actor,
  input: MarkAllNotificationsReadInput,
  now = new Date(),
) {
  const orgs = yield* resolveScopeOrganizations(actor, input);
  const enabledKinds = yield* enabledInAppKinds(actor.userId);
  if (orgs.length === 0 || enabledKinds.length === 0) return { marked: 0 };
  const orgIds = orgs.map((org) => org.id);
  const at = now.toISOString();
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.execute<{ notificationId: string }>(sql`
    insert into notification_receipt (notification_id, user_id, read_at)
    select n.id, ${actor.userId}::uuid, ${at}::timestamptz
    from notification n
    left join notification_receipt r
      on r.notification_id = n.id and r.user_id = ${actor.userId}::uuid
    where ${orgFilterSql(orgIds)}
      and n.status = 'active'
      and n.kind in (${textListSql(enabledKinds)})
      and (n.auto_resolve_at is null or n.auto_resolve_at > ${at}::timestamptz)
      and r.read_at is null
    on conflict (notification_id, user_id)
    do update set read_at = coalesce(notification_receipt.read_at, excluded.read_at)
    returning notification_id as "notificationId"
  `, "objects");
  return { marked: rows.length };
});
