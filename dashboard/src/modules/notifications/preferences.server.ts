import "@tanstack/react-start/server-only";
import { eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import * as EffectRecord from "effect/Record";
import type { Actor } from "#/modules/identity/actor";
import { user } from "#/modules/identity/tables";
import {
  DEFAULT_NOTIFICATION_CHANNEL,
  DEFAULT_NOTIFICATION_IN_APP,
  NOTIFICATION_TYPES,
  type NotificationChannel,
  type NotificationSettings,
  type NotificationType,
} from "#/modules/notifications/notification-types";
import { notificationPreference } from "#/modules/notifications/tables";
import type { UnsubscribeTarget } from "#/modules/notifications/unsubscribe-token.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";

export const getNotificationSettings = Effect.fn("Notifications.getSettings")(function* (actor: Actor) {
  const config = yield* AppConfig;
  const { drizzle } = yield* Database;
  const rows = yield* drizzle
    .select({
      type: notificationPreference.type,
      channel: notificationPreference.channel,
      inApp: notificationPreference.inApp,
    })
    .from(notificationPreference)
    .where(eq(notificationPreference.userId, actor.userId));
  const chosenChannel = new Map(rows.map((row) => [row.type, row.channel]));
  const chosenInApp = new Map(rows.map((row) => [row.type, row.inApp]));
  const channels = EffectRecord.map(NOTIFICATION_TYPES, (_, type) => chosenChannel.get(type) ?? DEFAULT_NOTIFICATION_CHANNEL);
  const inApp = EffectRecord.map(NOTIFICATION_TYPES, (_, type) => chosenInApp.get(type) ?? DEFAULT_NOTIFICATION_IN_APP);
  return {
    mailOn: config.mail !== null,
    shippingOn: config.observeCollectorUrl !== undefined,
    channels,
    inApp,
  } satisfies NotificationSettings;
});

export const setNotificationChannel = Effect.fn("Notifications.setChannel")(function* (
  userId: string,
  type: NotificationType,
  channel: NotificationChannel,
) {
  const { drizzle } = yield* Database;
  yield* drizzle
    .insert(notificationPreference)
    .values({ userId, type, channel })
    .onConflictDoUpdate({
      target: [notificationPreference.userId, notificationPreference.type],
      set: { channel, updatedAt: sql`now()` },
    });
});

export const setNotificationInApp = Effect.fn("Notifications.setInApp")(function* (
  userId: string,
  type: NotificationType,
  inApp: boolean,
) {
  const { drizzle } = yield* Database;
  yield* drizzle
    .insert(notificationPreference)
    .values({ userId, type, channel: DEFAULT_NOTIFICATION_CHANNEL, inApp })
    .onConflictDoUpdate({
      target: [notificationPreference.userId, notificationPreference.type],
      set: { inApp, updatedAt: sql`now()` },
    });
});

/** A deleted user's old link still answers, and writes nothing. Email unsubscribe leaves in-app notifications enabled. */
export const unsubscribe = Effect.fn("Notifications.unsubscribe")(function* (target: UnsubscribeTarget) {
  const { drizzle } = yield* Database;
  const known = yield* drizzle.select({ id: user.id }).from(user).where(eq(user.id, target.userId)).limit(1);
  if (known.length > 0) yield* setNotificationChannel(target.userId, target.type, "none");
});
