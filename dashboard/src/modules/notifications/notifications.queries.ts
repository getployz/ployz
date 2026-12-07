/** @data-source remote: the signed-in user's notification preferences and inbox feed; preferences are stale after a minute and inbox polls every 30s while mounted */
import { queryOptions, useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import {
  highestSeverity,
  type InboxNotificationsFeed,
  type MarkAllNotificationsReadInput,
  type NotificationScope,
  type NotificationSettings,
  type SetNotificationChannel,
  type SetNotificationInApp,
} from "#/modules/notifications/notification-types";
import {
  getNotificationSettingsServerFn,
  listInboxNotificationsServerFn,
  manualResolveNotificationServerFn,
  markAllNotificationsReadServerFn,
  markNotificationReadServerFn,
  setNotificationChannelServerFn,
  setNotificationInAppServerFn,
} from "#/modules/notifications/notifications.functions";

const settingsKey = ["notification-settings"] as const;
const inboxRootKey = ["inbox-notifications"] as const;

const INBOX_POLL_MS = 30_000;

export const inboxNotificationsKey = (scope: NotificationScope, organizationSlug?: string) =>
  [...inboxRootKey, scope, scope === "organization" ? (organizationSlug ?? "") : "all"] as const;

/** The signed-in user's email and in-app notification choices. */
export const notificationSettingsQueryOptions = () =>
  queryOptions({
    queryKey: settingsKey,
    queryFn: () => getNotificationSettingsServerFn(),
    staleTime: 60_000,
  });

/** Active and recently resolved notifications for the Inbox Bell badge and feed. */
export function inboxNotificationsOptions(scope: NotificationScope, organizationSlug?: string) {
  return queryOptions({
    queryKey: inboxNotificationsKey(scope, organizationSlug),
    queryFn: () =>
      listInboxNotificationsServerFn({
        data: scope === "organization" && organizationSlug !== undefined
          ? { scope, organizationSlug }
          : { scope },
      }),
    staleTime: 15_000,
    refetchInterval: INBOX_POLL_MS,
  });
}

function summarizeFeed(feed: InboxNotificationsFeed): InboxNotificationsFeed {
  return {
    ...feed,
    unreadActiveCount: feed.active.filter((item) => !item.isRead).length,
    highestUnreadSeverity: highestSeverity(feed.active),
  };
}

export function useSetNotificationChannel() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (data: SetNotificationChannel) => setNotificationChannelServerFn({ data }),
    onMutate: async ({ type, channel }) => {
      await queryClient.cancelQueries({ queryKey: settingsKey });
      const previous = queryClient.getQueryData<NotificationSettings>(settingsKey);
      queryClient.setQueryData<NotificationSettings>(settingsKey, (settings) =>
        settings ? { ...settings, channels: { ...settings.channels, [type]: channel } } : settings);
      return { previous };
    },
    onError: (error, _variables, context) => {
      queryClient.setQueryData(settingsKey, context?.previous);
      toast.error(toErrorMessage(error, "Couldn't save"));
    },
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: settingsKey });
    },
  });
}

export function useSetNotificationInApp() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (data: SetNotificationInApp) => setNotificationInAppServerFn({ data }),
    onMutate: async ({ type, inApp }) => {
      await queryClient.cancelQueries({ queryKey: settingsKey });
      const previous = queryClient.getQueryData<NotificationSettings>(settingsKey);
      queryClient.setQueryData<NotificationSettings>(settingsKey, (settings) =>
        settings ? { ...settings, inApp: { ...settings.inApp, [type]: inApp } } : settings);
      return { previous };
    },
    onError: (error, _variables, context) => {
      queryClient.setQueryData(settingsKey, context?.previous);
      toast.error(toErrorMessage(error, "Couldn't save"));
    },
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: settingsKey });
      void queryClient.invalidateQueries({ queryKey: inboxRootKey });
    },
  });
}

export function useMarkNotificationRead() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (notificationId: string) => markNotificationReadServerFn({ data: { notificationId } }),
    onMutate: async (notificationId) => {
      await queryClient.cancelQueries({ queryKey: inboxRootKey });
      const previous = queryClient.getQueriesData<InboxNotificationsFeed>({ queryKey: inboxRootKey });
      queryClient.setQueriesData<InboxNotificationsFeed>({ queryKey: inboxRootKey }, (feed) => {
        if (!feed) return feed;
        return summarizeFeed({
          ...feed,
          active: feed.active.map((item) => item.id === notificationId ? { ...item, isRead: true } : item),
          resolved: feed.resolved.map((item) => item.id === notificationId ? { ...item, isRead: true } : item),
        });
      });
      return { previous };
    },
    onError: (_error, _notificationId, context) => {
      for (const [key, data] of context?.previous ?? []) queryClient.setQueryData(key, data);
    },
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: inboxRootKey });
    },
  });
}

export function useMarkAllNotificationsRead() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (data: MarkAllNotificationsReadInput) => markAllNotificationsReadServerFn({ data }),
    onMutate: async ({ scope, organizationSlug }) => {
      await queryClient.cancelQueries({ queryKey: inboxRootKey });
      const previous = queryClient.getQueriesData<InboxNotificationsFeed>({ queryKey: inboxRootKey });
      queryClient.setQueriesData<InboxNotificationsFeed>({ queryKey: inboxRootKey }, (feed) => {
        if (!feed) return feed;
        const matches = (slug: string) => scope === "all" || slug === organizationSlug;
        return summarizeFeed({
          ...feed,
          active: feed.active.map((item) => matches(item.organizationSlug) ? { ...item, isRead: true } : item),
        });
      });
      return { previous };
    },
    onError: (error, _variables, context) => {
      for (const [key, data] of context?.previous ?? []) queryClient.setQueryData(key, data);
      toast.error(toErrorMessage(error, "Couldn't mark all read"));
    },
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: inboxRootKey });
    },
  });
}

export function useManualResolveNotification() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (notificationId: string) => manualResolveNotificationServerFn({ data: { notificationId } }),
    onMutate: async (notificationId) => {
      await queryClient.cancelQueries({ queryKey: inboxRootKey });
      const previous = queryClient.getQueriesData<InboxNotificationsFeed>({ queryKey: inboxRootKey });
      const nowIso = new Date().toISOString();
      queryClient.setQueriesData<InboxNotificationsFeed>({ queryKey: inboxRootKey }, (feed) => {
        if (!feed) return feed;
        const target = feed.active.find((item) => item.id === notificationId);
        if (!target) return feed;
        const resolvedItem = { ...target, status: "resolved" as const, resolvedAt: nowIso, updatedAt: nowIso };
        return summarizeFeed({
          ...feed,
          active: feed.active.filter((item) => item.id !== notificationId),
          resolved: [resolvedItem, ...feed.resolved],
        });
      });
      return { previous };
    },
    onError: (error, _notificationId, context) => {
      for (const [key, data] of context?.previous ?? []) queryClient.setQueryData(key, data);
      toast.error(toErrorMessage(error, "Couldn't resolve notification"));
    },
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: inboxRootKey });
    },
  });
}
