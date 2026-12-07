import { Schema } from "effect";

/** The notification types Cloud tracks. Each has per-user Email (`email` | `none`) and In-app (`boolean`) preferences. */
export const NOTIFICATION_TYPES = {
  uptime: {
    label: "Uptime incidents",
    description: "When a check goes down, and when it recovers.",
    unsubscribe: "Turn off uptime emails",
    emails: "uptime emails",
  },
  "deploy-failed": {
    label: "Failed GitHub deploys",
    description: "When a deploy from a push or pull request fails, or leaves a service waiting.",
    unsubscribe: "Turn off failed deploy emails",
    emails: "failed deploy emails",
  },
  "upgrade-failed": {
    label: "Failed automatic upgrades",
    description: "When an automatic server upgrade fails.",
    unsubscribe: "Turn off failed upgrade emails",
    emails: "failed upgrade emails",
  },
  crash: {
    label: "Crashed services",
    description: "When a service exits with an error or runs out of memory.",
    unsubscribe: "Turn off crash emails",
    emails: "crash emails",
  },
} as const;

export type NotificationType = keyof typeof NOTIFICATION_TYPES;

export const isNotificationType = (value: string): value is NotificationType => Object.hasOwn(NOTIFICATION_TYPES, value);

export const NOTIFICATION_TYPE_IDS = Object.keys(NOTIFICATION_TYPES).filter(isNotificationType);

export const NOTIFICATION_CHANNELS = ["email", "none"] as const;

export type NotificationChannel = (typeof NOTIFICATION_CHANNELS)[number];

/** No stored preference means Email and In-app are both on. */
export const DEFAULT_NOTIFICATION_CHANNEL: NotificationChannel = "email";
export const DEFAULT_NOTIFICATION_IN_APP = true;

export const NOTIFICATION_SEVERITIES = ["destructive", "warning", "info"] as const;
export type NotificationSeverity = (typeof NOTIFICATION_SEVERITIES)[number];

export const NOTIFICATION_STATUSES = ["active", "resolved"] as const;
export type NotificationStatus = (typeof NOTIFICATION_STATUSES)[number];

export const NOTIFICATION_RESOURCE_KINDS = ["service", "environment", "server", "deployment"] as const;
export type NotificationResourceKind = (typeof NOTIFICATION_RESOURCE_KINDS)[number];

export const NOTIFICATION_SCOPES = ["organization", "all"] as const;
export type NotificationScope = (typeof NOTIFICATION_SCOPES)[number];

export type NotificationTarget =
  | {
      readonly kind: "service";
      readonly organizationSlug: string;
      readonly project: string;
      readonly environment: string;
      readonly serviceId: string;
      readonly tab: "deployments" | "variables" | "logs" | "monitoring" | "settings";
      readonly from?: string;
      readonly to?: string;
    }
  | {
      readonly kind: "deployment";
      readonly organizationSlug: string;
      readonly project: string;
      readonly environment: string;
      readonly deploymentId: string;
      readonly job?: string;
    }
  | {
      readonly kind: "server";
      readonly organizationSlug: string;
      readonly machineId?: string;
    }
  | {
      readonly kind: "environment";
      readonly organizationSlug: string;
      readonly project: string;
      readonly environment: string;
    };

export function notificationTargetHref(target: NotificationTarget): string {
  const seg = (value: string) => encodeURIComponent(value);
  switch (target.kind) {
    case "service": {
      const search = new URLSearchParams({ tab: target.tab });
      if (target.from !== undefined) search.set("from", target.from);
      if (target.to !== undefined) search.set("to", target.to);
      return `/cloud/${target.organizationSlug}/${seg(target.project)}/${seg(target.environment)}/services/${seg(target.serviceId)}?${search.toString()}`;
    }
    case "deployment": {
      const search = target.job !== undefined ? `?job=${encodeURIComponent(target.job)}` : "";
      return `/cloud/${target.organizationSlug}/${seg(target.project)}/${seg(target.environment)}/deployments/${seg(target.deploymentId)}${search}`;
    }
    case "server":
      return target.machineId !== undefined
        ? `/cloud/${target.organizationSlug}/~/servers/${target.machineId}`
        : `/cloud/${target.organizationSlug}/~/servers`;
    case "environment":
      return `/cloud/${target.organizationSlug}/${seg(target.project)}/${seg(target.environment)}`;
  }
}

export const SetNotificationChannel = Schema.Struct({
  type: Schema.Literals(NOTIFICATION_TYPE_IDS),
  channel: Schema.Literals(NOTIFICATION_CHANNELS),
});
export type SetNotificationChannel = typeof SetNotificationChannel.Type;

export const SetNotificationInApp = Schema.Struct({
  type: Schema.Literals(NOTIFICATION_TYPE_IDS),
  inApp: Schema.Boolean,
});
export type SetNotificationInApp = typeof SetNotificationInApp.Type;

export const ListInboxNotificationsInput = Schema.Struct({
  scope: Schema.Literals(NOTIFICATION_SCOPES),
  organizationSlug: Schema.optionalKey(Schema.NonEmptyString),
});
export type ListInboxNotificationsInput = typeof ListInboxNotificationsInput.Type;

export const MarkNotificationReadInput = Schema.Struct({
  notificationId: Schema.NonEmptyString,
});
export type MarkNotificationReadInput = typeof MarkNotificationReadInput.Type;

export const MarkAllNotificationsReadInput = Schema.Struct({
  scope: Schema.Literals(NOTIFICATION_SCOPES),
  organizationSlug: Schema.optionalKey(Schema.NonEmptyString),
});
export type MarkAllNotificationsReadInput = typeof MarkAllNotificationsReadInput.Type;

export const ManualResolveNotificationInput = Schema.Struct({
  notificationId: Schema.NonEmptyString,
});
export type ManualResolveNotificationInput = typeof ManualResolveNotificationInput.Type;

export type InboxNotificationItem = {
  readonly id: string;
  readonly organizationId: string;
  readonly organizationSlug: string;
  readonly organizationName: string;
  readonly kind: NotificationType;
  readonly severity: NotificationSeverity;
  readonly status: NotificationStatus;
  readonly title: string;
  readonly body: string;
  readonly target: NotificationTarget | null;
  readonly count: number;
  readonly isRead: boolean;
  readonly resolvedAt: string | null;
  readonly resolvedByName: string | null;
  readonly createdAt: string;
  readonly updatedAt: string;
};

export type InboxNotificationsFeed = {
  readonly active: readonly InboxNotificationItem[];
  readonly resolved: readonly InboxNotificationItem[];
  readonly unreadActiveCount: number;
  readonly highestUnreadSeverity: NotificationSeverity | null;
};

export const SEVERITY_RANK = {
  destructive: 3,
  warning: 2,
  info: 1,
} as const satisfies Record<NotificationSeverity, number>;

export function highestSeverity(items: readonly Pick<InboxNotificationItem, "severity" | "isRead">[]): NotificationSeverity | null {
  let best: NotificationSeverity | null = null;
  for (const item of items) {
    if (item.isRead) continue;
    if (best === null || SEVERITY_RANK[item.severity] > SEVERITY_RANK[best]) best = item.severity;
  }
  return best;
}

/**
 * `mailOn` is false on a Cloud with no Mailer, where email choices show but can't be changed. `shippingOn` is false on a Cloud
 * that keeps no observe data, where crash notifications have nothing to emit from.
 */
export type NotificationSettings = {
  readonly mailOn: boolean;
  readonly shippingOn: boolean;
  readonly channels: Readonly<Record<NotificationType, NotificationChannel>>;
  readonly inApp: Readonly<Record<NotificationType, boolean>>;
};
