import "@tanstack/react-start/server-only";
import type { ConfigQuery, DomainRow, EnvironmentSummary } from "@ployz/sdk";
import { eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { gatherDomainEvidence } from "#/modules/config-store/domain-evidence.server";
import { cloudStore, storeTry } from "#/modules/config-store/store-sdk.server";
import type { StoreRead } from "#/modules/config-store/store.contract";
import { parseErrorEvidence } from "#/modules/inngest/error-evidence";
import {
  emitNotification,
  listActiveNotificationsByKind,
  resolveNotification,
} from "#/modules/notifications/notifications.server";
import type { NotificationTarget } from "#/modules/notifications/notification-types";
import { organization } from "#/modules/organization/tables";
import { Database } from "#/server/database.server";

export const domainKeyOf = (domain: { readonly hostname: string | null; readonly prefix?: string }) =>
  domain.hostname ?? domain.prefix ?? "";

const environmentDomainDedupePrefix = (environmentId: string) => `domain-attention:${environmentId}:`;

export const serviceDomainDedupeKey = (environmentId: string, service: string, domainKey: string) =>
  `${environmentDomainDedupePrefix(environmentId)}${service}:${domainKey}`;

export const serviceDomainResourceId = (environmentId: string, domainKey: string) =>
  `${environmentId}:${domainKey}`;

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
  readonly everyDomainListed?: boolean;
};

export const syncServiceDomainNotifications = Effect.fn("DomainAttentionNotifications.syncServiceDomains")(function* (
  organizationId: string,
  environment: Pick<EnvironmentSummary, "id" | "project" | "name">,
  domains: readonly DomainRow[],
  options: SyncServiceDomainOptions = {},
) {
  const now = options.now ?? new Date();
  const attention = domains.filter((domain) => domain.status === "needs_attention");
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

  if (options.everyDomainListed === true) {
    const listed = new Set(domains.map((domain) => serviceDomainDedupeKey(environment.id, domain.service, domainKeyOf(domain))));
    const environmentPrefix = environmentDomainDedupePrefix(environment.id);
    for (const dedupeKey of active.keys()) {
      if (!dedupeKey.startsWith(environmentPrefix) || listed.has(dedupeKey)) continue;
      resolved += yield* resolveNotification(organizationId, dedupeKey, now);
    }
  }

  return { emitted, resolved };
});

type SweptDomainEnvironment = {
  readonly organizationId: string;
  readonly environmentId: string;
  readonly project: string;
  readonly environment: string;
};

const listSweptDomainEnvironments = Effect.fn("DomainAttentionNotifications.listSweptDomainEnvironments")(function* () {
  const { drizzle } = yield* Database;
  return yield* drizzle.execute<SweptDomainEnvironment>(sql`
    select
      a.organization_id as "organizationId",
      e.id as "environmentId",
      p.name as "project",
      e.name as "environment"
    from config_applied a
    join config_environment e on e.id = a.environment_id
    join config_project p on p.id = e.project_id
    where a.node_type = 'service'
      and (
        (jsonb_typeof((a.node::jsonb)->'config'->'routes') = 'array' and jsonb_array_length((a.node::jsonb)->'config'->'routes') > 0)
        or (jsonb_typeof((a.node::jsonb)->'config'->'managedHostnames') = 'array' and jsonb_array_length((a.node::jsonb)->'config'->'managedHostnames') > 0)
      )
    union
    select
      e.organization_id as "organizationId",
      e.id as "environmentId",
      p.name as "project",
      e.name as "environment"
    from notification n
    join config_environment e on e.organization_id = n.organization_id::text
      and starts_with(n.dedupe_key, 'domain-attention:' || e.id || ':')
    join config_project p on p.id = e.project_id
    where n.kind = 'domain-attention' and n.status = 'active'
    order by "organizationId", "environmentId"
  `, "objects").pipe(
    Effect.catchIf(
      (error) => parseErrorEvidence(error).code === "42P01",
      () => Effect.succeed<SweptDomainEnvironment[]>([]),
    ),
  );
});

export const sweepServiceDomainNotifications = Effect.fn("DomainAttentionNotifications.sweepServiceDomains")(function* (
  now = new Date(),
) {
  const targets = yield* listSweptDomainEnvironments();
  if (targets.length === 0) {
    return { environments: 0, emitted: 0, resolved: 0 };
  }

  const store = yield* cloudStore;
  const byOrg = new Map<string, SweptDomainEnvironment[]>();
  for (const target of targets) {
    const existing = byOrg.get(target.organizationId);
    if (existing === undefined) {
      byOrg.set(target.organizationId, [target]);
    } else {
      existing.push(target);
    }
  }

  let environments = 0;
  let emitted = 0;
  let resolved = 0;

  for (const [organizationId, orgTargets] of byOrg) {
    const read: StoreRead = (query) => store.read(organizationId, query);
    for (let index = 0; index < orgTargets.length; index += 1) {
      const target = orgTargets[index];
      if (target === undefined) continue;
      const environment = { project: target.project, environment: target.environment };
      const query: Extract<ConfigQuery, { query: "domains" }> = {
        query: "domains",
        environment,
        service: null,
      };
      const result = yield* Effect.gen(function* () {
        const domainsEvidence = yield* gatherDomainEvidence(
          organizationId,
          { operation: "read", query },
          read,
          { freshObservation: index === 0 },
        );
        const view = yield* storeTry(() =>
          store.read(organizationId, query, { repositories: [], domains: domainsEvidence }),
        );
        const servicesByName = yield* Effect.cached(
          storeTry(() => read({
            query: "services",
            environment,
          })).pipe(
            Effect.map((servicesView) => new Map(servicesView.services.map((service) => [service.name, service.id]))),
            Effect.catch(() => Effect.succeed(new Map<string, string>())),
          ),
        );
        return yield* syncServiceDomainNotifications(organizationId, view.environment, view.domains, {
          now,
          everyDomainListed: true,
          resolveServiceId: (serviceName) => Effect.map(servicesByName, (byName) => byName.get(serviceName) ?? null),
        });
      }).pipe(
        Effect.catchCause((cause) =>
          Effect.logWarning("Could not sweep service domain notifications.", {
            organizationId,
            environmentId: target.environmentId,
            cause,
          }).pipe(Effect.as(null)),
        ),
      );
      if (result !== null) {
        environments += 1;
        emitted += result.emitted;
        resolved += result.resolved;
      }
    }
  }

  return { environments, emitted, resolved };
});
