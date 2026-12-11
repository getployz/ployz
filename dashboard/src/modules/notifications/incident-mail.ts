import type { MailContent } from "#/modules/mail/layout";
import { notificationTargetHref, type NotificationTarget } from "#/modules/notifications/notification-types";

/** The kinds whose email repeats the Inbox row: a Server or Volume that needs a look. */
const INCIDENT_MAIL_TYPES = ["server-offline", "volume-space", "server-disk-space"] as const;
export type IncidentMailType = (typeof INCIDENT_MAIL_TYPES)[number];

export const isIncidentMailType = (kind: string): kind is IncidentMailType => INCIDENT_MAIL_TYPES.some((type) => type === kind);

export type IncidentMail = {
  readonly type: IncidentMailType;
  readonly organization: { readonly name: string; readonly slug: string };
  readonly title: string;
  readonly body: string;
  readonly target: NotificationTarget;
  readonly origin: string;
};

const NEXT_STEP = {
  "server-offline": null,
  "volume-space": "A full volume stops writes from the services that mount it. Grow the volume or free space on it.",
  "server-disk-space": "A full disk stops deploys, builds and writes on this server. Free space or move volumes to another server.",
} as const satisfies Record<IncidentMailType, string | null>;

const ACTION = {
  server: "View server",
  volume: "View volume",
  service: "View service",
  deployment: "View deployment",
  environment: "View environment",
} as const satisfies Record<NotificationTarget["kind"], string>;

export function incidentMail({ type, organization, title, body, target, origin }: IncidentMail): Omit<MailContent, "unsubscribe"> {
  const next = NEXT_STEP[type];
  return {
    subject: `${title} in ${organization.name}`,
    preview: body,
    title,
    paragraphs: next === null ? [body] : [body, next],
    action: { label: ACTION[target.kind], url: `${origin}${notificationTargetHref(target)}` },
    reason: `You're getting this as a member of ${organization.name} on Ployz.`,
  };
}

const ACME = { name: "Acme", slug: "acme" };
const WEB_1 = "a".repeat(32);

/** Previews: one of each kind. */
export const incidentSamples = (origin: string) => ({
  "server-offline": incidentMail({
    type: "server-offline",
    organization: ACME,
    title: "web-1 is offline",
    body: "Ployz Cloud can't reach this server's daemon.",
    target: { kind: "server", organizationSlug: ACME.slug, machineId: WEB_1 },
    origin,
  }),
  "volume-space": incidentMail({
    type: "volume-space",
    organization: ACME,
    title: "postgres-data is 92% full",
    body: "shop / production · 9.2 GB of 10 GB used.",
    target: { kind: "volume", organizationSlug: ACME.slug, project: "shop", environment: "production", volumeId: "d".repeat(32) },
    origin,
  }),
  "server-disk-space": incidentMail({
    type: "server-disk-space",
    organization: ACME,
    title: "web-1's disk is 96% full",
    body: "154 GB of 160 GB used.",
    target: { kind: "server", organizationSlug: ACME.slug, machineId: WEB_1 },
    origin,
  }),
});
