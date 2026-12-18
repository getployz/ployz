import { Switch } from "#/components/ui/switch";
import {
  NOTIFICATION_TYPE_IDS,
  NOTIFICATION_TYPES,
  type NotificationSettings,
  type NotificationType,
  type SetNotificationChannel,
  type SetNotificationInApp,
} from "#/modules/notifications/notification-types";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { docsUrl } from "#/lib/docs";

export const EMAIL_SETUP_DOCS = docsUrl("/docs/self-hosting#2-configure");
/** What the row of a kind that reads observe data says on a Cloud that keeps none. */
function needsShippingHint(type: NotificationType): string | undefined {
  if (type === "crash") return "Crash notifications need Cloud log shipping.";
  if (type === "server-disk-space") return "Disk space notifications need Cloud log shipping.";
  return undefined;
}

export const LOG_SHIPPING_DOCS = docsUrl("/docs/self-hosting#keep-logs-and-metrics-in-cloud-optional");

const LINK = "underline underline-offset-4 hover:text-foreground";

export function NotificationsSection({ settings, onInAppChange, onChannelChange }: {
  settings: NotificationSettings;
  onInAppChange: (change: SetNotificationInApp) => void;
  onChannelChange: (change: SetNotificationChannel) => void;
}) {
  return (
    <SettingsSection
      id="notifications"
      title="Notifications"
      description={settings.mailOn ? undefined : (
        <>Email isn't set up on this Cloud. <a href={EMAIL_SETUP_DOCS} target="_blank" rel="noreferrer" className={LINK}>Set up email</a></>
      )}
    >
      {NOTIFICATION_TYPE_IDS.map((type) => {
        const { label, description, supportsEmail } = NOTIFICATION_TYPES[type];
        const needsShipping = settings.shippingOn ? undefined : needsShippingHint(type);
        return (
          <SettingsRow
            key={type}
            label={label}
            hint={needsShipping !== undefined ? (
              <>{needsShipping} <a href={LOG_SHIPPING_DOCS} target="_blank" rel="noreferrer" className={LINK}>Set up log shipping</a></>
            ) : description}
            commit="change"
            control={(
              <div className="flex items-center gap-4">
                <span className="flex items-center gap-2 text-sm">
                  <Switch aria-label={`${label}: In-app`} checked={settings.inApp[type]}
                    onCheckedChange={(inApp) => onInAppChange({ type, inApp })} />
                  In-app
                </span>
                {supportsEmail && (
                  <span className="flex items-center gap-2 text-sm">
                    <Switch aria-label={`${label}: Email`} checked={settings.channels[type] === "email"} disabled={!settings.mailOn}
                      onCheckedChange={(checked) => onChannelChange({ type, channel: checked ? "email" : "none" })} />
                    Email
                  </span>
                )}
              </div>
            )}
          />
        );
      })}
    </SettingsSection>
  );
}
