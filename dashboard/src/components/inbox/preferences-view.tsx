import { useQuery } from "@tanstack/react-query";
import { ArrowLeftIcon } from "lucide-react";
import { Button } from "#/components/ui/button";
import { notificationSettingsQueryOptions, useSetNotificationChannel, useSetNotificationInApp } from "#/modules/notifications/notifications.queries";
import { NotificationsSection } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/notifications-section";

/** The Inbox's own notification preferences, the same switches as Account settings. */
export function PreferencesView({ onBack }: { onBack: () => void }) {
  const settings = useQuery(notificationSettingsQueryOptions()).data;
  const setInApp = useSetNotificationInApp();
  const setChannel = useSetNotificationChannel();
  return (
    <div className="flex flex-col gap-3">
      <Button variant="ghost" size="sm" className="self-start" onClick={onBack}>
        <ArrowLeftIcon data-icon="inline-start" aria-hidden />Back
      </Button>
      {settings && (
        <NotificationsSection settings={settings}
          onInAppChange={(change) => setInApp.mutate(change)}
          onChannelChange={(change) => setChannel.mutate(change)} />
      )}
    </div>
  );
}
