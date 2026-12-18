import { createServerFn } from "@tanstack/react-start";
import {
  ListInboxNotificationsInput,
  ManualResolveNotificationInput,
  MarkAllNotificationsReadInput,
  MarkNotificationReadInput,
  SetNotificationChannel,
  SetNotificationInApp,
} from "#/modules/notifications/notification-types";
import {
  listInboxNotifications,
  manualResolveNotification,
  markAllRead,
  markRead,
} from "#/modules/notifications/notifications.server";
import {
  getNotificationSettings,
  setNotificationChannel,
  setNotificationInApp,
} from "#/modules/notifications/preferences.server";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

export const getNotificationSettingsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .handler(({ context }) => runActor(context, getNotificationSettings(context.actor)));

export const setNotificationChannelServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(SetNotificationChannel))
  .handler(({ context, data }) => runActor(context, setNotificationChannel(context.actor.userId, data.type, data.channel)));

export const setNotificationInAppServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(SetNotificationInApp))
  .handler(({ context, data }) => runActor(context, setNotificationInApp(context.actor.userId, data.type, data.inApp)));

export const listInboxNotificationsServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(ListInboxNotificationsInput))
  .handler(({ context, data }) => runActor(context, listInboxNotifications(context.actor, data)));

export const markNotificationReadServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(MarkNotificationReadInput))
  .handler(({ context, data }) => runActor(context, markRead(context.actor, data.notificationId)));

export const markAllNotificationsReadServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(MarkAllNotificationsReadInput))
  .handler(({ context, data }) => runActor(context, markAllRead(context.actor, data)));

export const manualResolveNotificationServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(ManualResolveNotificationInput))
  .handler(({ context, data }) => runActor(context, manualResolveNotification(context.actor, data.notificationId)));
