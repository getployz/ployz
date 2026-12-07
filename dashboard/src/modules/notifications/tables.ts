import { sql } from "drizzle-orm";
import { boolean, check, index, integer, jsonb, pgTable, primaryKey, text, timestamp, uniqueIndex, uuid } from "drizzle-orm/pg-core";
import { createdAt, sqlStringLiterals, updatedAt } from "#/db/tables";
import { user } from "#/modules/identity/tables";
import { organization } from "#/modules/organization/tables";
import {
  DEFAULT_NOTIFICATION_CHANNEL,
  NOTIFICATION_CHANNELS,
  NOTIFICATION_RESOURCE_KINDS,
  NOTIFICATION_SEVERITIES,
  NOTIFICATION_STATUSES,
  NOTIFICATION_TYPE_IDS,
  type NotificationChannel,
  type NotificationResourceKind,
  type NotificationSeverity,
  type NotificationStatus,
  type NotificationTarget,
  type NotificationType,
} from "#/modules/notifications/notification-types";

/** A user's choice for one notification type, across every Organization they belong to. No row means Email and In-app are both on. */
export const notificationPreference = pgTable(
  "notification_preference",
  {
    userId: uuid("user_id")
      .notNull()
      .references(() => user.id, { onDelete: "cascade" }),
    type: text("type").notNull().$type<NotificationType>(),
    channel: text("channel").notNull().default(DEFAULT_NOTIFICATION_CHANNEL).$type<NotificationChannel>(),
    inApp: boolean("in_app").notNull().default(true),
    updatedAt,
  },
  (table) => [
    primaryKey({ columns: [table.userId, table.type] }),
    check("notification_preference_type_check", sql`${table.type} in (${sqlStringLiterals(NOTIFICATION_TYPE_IDS)})`),
    check("notification_preference_channel_check", sql`${table.channel} in (${sqlStringLiterals(NOTIFICATION_CHANNELS)})`),
  ],
);

/** An organization-scoped operational notification surfaced in the Inbox, deduplicated while active. */
export const notification = pgTable(
  "notification",
  {
    id: uuid("id").defaultRandom().primaryKey(),
    organizationId: uuid("organization_id")
      .notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    kind: text("kind").notNull().$type<NotificationType>(),
    dedupeKey: text("dedupe_key").notNull(),
    severity: text("severity").notNull().$type<NotificationSeverity>(),
    status: text("status").notNull().default("active").$type<NotificationStatus>(),
    title: text("title").notNull(),
    body: text("body").notNull(),
    target: jsonb("target").$type<NotificationTarget | null>(),
    resourceKind: text("resource_kind").$type<NotificationResourceKind | null>(),
    resourceId: text("resource_id"),
    count: integer("count").notNull().default(1),
    autoResolveAt: timestamp("auto_resolve_at", { mode: "date", withTimezone: true }),
    resolvedAt: timestamp("resolved_at", { mode: "date", withTimezone: true }),
    resolvedByUserId: uuid("resolved_by_user_id").references(() => user.id, { onDelete: "set null" }),
    createdAt,
    updatedAt,
  },
  (table) => [
    uniqueIndex("notification_active_dedupe_uidx")
      .on(table.organizationId, table.dedupeKey)
      .where(sql`${table.status} = 'active'`),
    index("notification_org_status_updated_idx").on(table.organizationId, table.status, table.updatedAt.desc()),
    index("notification_status_updated_idx").on(table.status, table.updatedAt.desc()),
    index("notification_active_resource_idx")
      .on(table.organizationId, table.resourceKind, table.resourceId)
      .where(sql`${table.status} = 'active'`),
    index("notification_auto_resolve_idx")
      .on(table.autoResolveAt)
      .where(sql`${table.status} = 'active' and ${table.autoResolveAt} is not null`),
    check("notification_kind_check", sql`${table.kind} in (${sqlStringLiterals(NOTIFICATION_TYPE_IDS)})`),
    check("notification_severity_check", sql`${table.severity} in (${sqlStringLiterals(NOTIFICATION_SEVERITIES)})`),
    check("notification_status_check", sql`${table.status} in (${sqlStringLiterals(NOTIFICATION_STATUSES)})`),
    check(
      "notification_resource_kind_check",
      sql`${table.resourceKind} is null or ${table.resourceKind} in (${sqlStringLiterals(NOTIFICATION_RESOURCE_KINDS)})`,
    ),
  ],
);

/** Per-user read and dismiss state for a notification. */
export const notificationReceipt = pgTable(
  "notification_receipt",
  {
    notificationId: uuid("notification_id")
      .notNull()
      .references(() => notification.id, { onDelete: "cascade" }),
    userId: uuid("user_id")
      .notNull()
      .references(() => user.id, { onDelete: "cascade" }),
    readAt: timestamp("read_at", { mode: "date", withTimezone: true }),
    dismissedAt: timestamp("dismissed_at", { mode: "date", withTimezone: true }),
  },
  (table) => [
    primaryKey({ columns: [table.notificationId, table.userId] }),
    index("notification_receipt_user_idx").on(table.userId, table.notificationId),
  ],
);
