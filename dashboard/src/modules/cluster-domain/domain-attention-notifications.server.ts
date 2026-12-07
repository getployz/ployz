import "@tanstack/react-start/server-only";
import type { DomainRow, EnvironmentSummary } from "@ployz/sdk";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { clusterDomainCopy, clusterDomainStatus } from "#/modules/cluster-domain/cluster-domain";
import type { OrganizationClusterDomain } from "#/modules/cluster-domain/tables";
import {
  emitNotification,
  listActiveNotificationsByKind,
  resolveNotification,
  resolveNotificationIfActive,
} from "#/modules/notifications/notifications.server";
import type { NotificationTarget } from "#/modules/notifications/notification-types";
import { organization } from "#/modules/organization/tables";
import { Database } from "#/server/database.server";

export const domainKeyOf = (domain: { readonly hostname: string | null; readonly prefix?: string }) =>
  domain.hostname ?? domain.prefix ?? "";

export const serviceDomainDedupeKey = (environmentId: string, service: string, domainKey: string) =>
  `domain-attention:${environmentId}:${service}:${domainKey}`;

export const serviceDomainResourceId = (environmentId: string, domainKey: string) =>
  `${environmentId}:${domainKey}`;

export const clusterDomainDedupeKey = (name: string) => `domain-attention:cluster:${name}`;

export const clusterDomainResourceId = (name: string) => `cluster:${name}`;

const loadOrganizationSlug = Effect.fn("DomainAttentionNotifications.loadOrgSlug")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle
    .select({ slug: organization.slug })
    .from(organization)
    .where(eq(organization.id, organizationId))
    .limit(1);
  return row?.slug ?? null;
});

export type SyncServiceDomainOptions = {
  readonly resolveServiceId?: (serviceName: string) => Effect.Effect<string | null>;
  readonly now?: Date;
};

/**
 * Sync `domain-attention` notifications from a Store `domains` or `domain` view.
 * Healthy ticks with no active alerts perform only a single read and zero writes to `notification`.
 */
export const syncServiceDomainNotifications = Effect.fn("DomainAttentionNotifications.syncServiceDomains")(function* (
  organizationId: string,
  environment: Pick<EnvironmentSummary, "id" | "project" | "name">,
  domains: readonly DomainRow[],
  options: SyncServiceDomainOptions = {},
) {
  const now = options.now ?? new Date();
  const attention = domains.filter((domain) => domain.status === "needs_attention" && domain.action?.type !== "deploy");
  const ready = domains.filter((domain) => domain.status === "ready");

  const active = yield* listActiveNotificationsByKind(organizationId, "domain-attention", now);
  if (attention.length === 0 && active.size === 0) {
    return { emitted: 0, resolved: 0 };
  }

  let organizationSlug: string | null | undefined;
  const serviceIds = new Map<string, string | null>();
  let emitted = 0;
  let resolved = 0;

  for (const domain of attention) {
    const key = domainKeyOf(domain);
    if (key.length === 0) continue;
    const dedupeKey = serviceDomainDedupeKey(environment.id, domain.service, key);
    const title = `${key} needs attention`;
    const place = `${environment.project} / ${environment.name} · ${domain.service}`;
    const body = domain.reason ? `${place} · ${domain.reason}` : place;
    const existing = active.get(dedupeKey);
    if (existing !== undefined && existing.severity === "warning" && existing.title === title && existing.body === body) {
      continue;
    }
    if (organizationSlug === undefined) {
      organizationSlug = yield* loadOrganizationSlug(organizationId);
    }
    if (organizationSlug === null) break;
    let serviceId = serviceIds.get(domain.service);
    if (serviceId === undefined) {
      serviceId = options.resolveServiceId ? yield* options.resolveServiceId(domain.service) : null;
      serviceIds.set(domain.service, serviceId);
    }
    const target: NotificationTarget = serviceId !== null
      ? {
          kind: "service",
          organizationSlug,
          project: environment.project,
          environment: environment.name,
          serviceId,
          tab: "settings",
        }
      : {
          kind: "environment",
          organizationSlug,
          project: environment.project,
          environment: environment.name,
        };
    yield* emitNotification({
      organizationId,
      kind: "domain-attention",
      dedupeKey,
      severity: "warning",
      title,
      body,
      target,
      resourceKind: "domain",
      resourceId: serviceDomainResourceId(environment.id, key),
      countMode: "keep",
      now,
    });
    emitted += 1;
  }

  for (const domain of ready) {
    const key = domainKeyOf(domain);
    if (key.length === 0) continue;
    const dedupeKey = serviceDomainDedupeKey(environment.id, domain.service, key);
    if (!active.has(dedupeKey)) continue;
    resolved += yield* resolveNotification(organizationId, dedupeKey, now);
  }

  return { emitted, resolved };
});

/**
 * Sync `domain-attention` for an organization's Cluster Domain after a probe check.
 * Ready ticks with no active alert perform zero write queries to `notification`.
 */
export const syncClusterDomainNotification = Effect.fn("DomainAttentionNotifications.syncClusterDomain")(function* (
  organizationId: string,
  row: Pick<OrganizationClusterDomain, "name" | "recordsSyncedAt" | "traffic" | "certificateNotAfter">,
  now = new Date(),
) {
  const status = clusterDomainStatus(row, now);
  const dedupeKey = clusterDomainDedupeKey(row.name);

  if (status.state.kind === "ready") {
    const resolved = yield* resolveNotificationIfActive(organizationId, dedupeKey, now);
    return { emitted: 0, resolved };
  }
  if (status.state.kind !== "attention") {
    return { emitted: 0, resolved: 0 };
  }

  const active = yield* listActiveNotificationsByKind(organizationId, "domain-attention", now);
  const title = `${row.name} needs attention`;
  const body = clusterDomainCopy(status).message ?? "Your cluster domain needs attention.";
  const existing = active.get(dedupeKey);
  if (existing !== undefined && existing.severity === "warning" && existing.title === title && existing.body === body) {
    return { emitted: 0, resolved: 0 };
  }

  const organizationSlug = yield* loadOrganizationSlug(organizationId);
  if (organizationSlug === null) return { emitted: 0, resolved: 0 };

  yield* emitNotification({
    organizationId,
    kind: "domain-attention",
    dedupeKey,
    severity: "warning",
    title,
    body,
    target: { kind: "server", organizationSlug },
    resourceKind: "domain",
    resourceId: clusterDomainResourceId(row.name),
    countMode: "keep",
    now,
  });
  return { emitted: 1, resolved: 0 };
});
