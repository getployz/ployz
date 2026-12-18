/** @data-source remote: no Config Store view; every read answers unavailable */
import { queryOptions } from "@tanstack/react-query";
import type { CollectionScope } from "#/collections/scope";
import { refusal } from "#/lib/refusal";
import type { StoreResult, StoreViewOf } from "./store.contract";
import { type AppliedQuery, type BuildLogQuery, type CanvasQuery, type ConfigItemQuery, type ConfigQuery, type ConfigsQuery, type HistoryAction, type DeploymentQuery, type DiffQuery, type DomainsQuery, type EnvironmentQuery, type EnvironmentRef, type EnvironmentsQuery, type NamespaceQuery, type ProjectsQuery, type RemovalsQuery, type RuleQuery, type ServicesQuery, type SyncQuery, type TemplatePlanQuery, type TrashQuery, type VolumesQuery } from "#/modules/config-store/store-view-types";

/** What every view answers: Cloud holds no Projects. */
const OFFLINE = { ok: false, refusal: refusal("unavailable", "Projects aren't available in the dashboard yet. Use your Servers directly.") } as const;

export const storeViewPrefix = (organizationSlug: string) => ["store-view", organizationSlug] as const;

export function storeViewOptions<Q extends ConfigQuery>(organizationSlug: string, scope: CollectionScope, query: Q) {
  return queryOptions({
    queryKey: [...storeViewPrefix(organizationSlug), scope.sessionId, scope.userId, query] as const,
    staleTime: Infinity,
    queryFn: async (): Promise<StoreResult<StoreViewOf<Q>>> => OFFLINE,
  });
}

/** A view the page can't show without: a refusal fails the route, whose error component words it. */
export function requireView<T>(result: StoreResult<T>): T {
  if (!result.ok) throw new Error(result.refusal.message);
  return result.value;
}

/** A fresh read of one Store view as a step of a user command: refused like every view. */
export async function fetchStoreView<Q extends ConfigQuery>(organizationSlug: string, scope: CollectionScope, query: Q): Promise<StoreViewOf<Q>> {
  return requireView(await scope.queryClient.fetchQuery(storeViewOptions(organizationSlug, scope, query)));
}

export function useStoreViews<const Qs extends readonly ConfigQuery[]>(_organizationSlug: string, queries: Qs):
  { [K in keyof Qs]: StoreResult<StoreViewOf<Qs[K]>> } {
  // SAFETY: OFFLINE is a refusal, which is a StoreResult of every view, and map keeps one entry per query.
  return queries.map(() => OFFLINE) as { [K in keyof Qs]: StoreResult<StoreViewOf<Qs[K]>> };
}

export function useStoreView<Q extends ConfigQuery>(organizationSlug: string, query: Q): StoreResult<StoreViewOf<Q>> {
  return useStoreViews(organizationSlug, [query] as const)[0];
}

export function useCachedStoreView<Q extends ConfigQuery>(_organizationSlug: string, query: Q | null): StoreResult<StoreViewOf<Q>> | undefined {
  return query === null ? undefined : OFFLINE;
}

export type CachedStoreRead<T> = { result: StoreResult<T> | undefined; failed: boolean };

export function useCachedStoreRead<Q extends ConfigQuery>(organizationSlug: string, query: Q | null): CachedStoreRead<StoreViewOf<Q>> & { refetch: () => void } {
  return { result: useCachedStoreView(organizationSlug, query), failed: false, refetch: () => {} };
}

/** An Environment's Deployments, a page at a time: none. */
export function useStoreDeployments(_organizationSlug: string, _environment: EnvironmentRef) {
  const pages: StoreViewOf<{ query: "deployments"; environment: EnvironmentRef; limit: null; cursor: null }>[] = [];
  return { data: { pages }, hasNextPage: false, isFetchingNextPage: false, fetchNextPage: async () => {} };
}

/** Unified canvas snapshot: compact Settings, Services, Diff, Volumes, Configs, Namespace and Rule in one Store read. */
export function canvasQuery(environment: EnvironmentRef): { query: "canvas" } & CanvasQuery {
  return { query: "canvas", environment };
}

/** An Environment's Settings (every one, defaults included): the view Service editors read and edit. */
export function environmentSettingsQuery(environment: EnvironmentRef): { query: "environment" } & EnvironmentQuery {
  return { query: "environment", environment, path: null, all: true };
}

export function appliedQuery(environment: EnvironmentRef): { query: "applied" } & AppliedQuery {
  return { query: "applied", environment };
}

/** An Environment's Services, staged removals included: what its canvas draws. */
export function servicesQuery(environment: EnvironmentRef): { query: "services" } & ServicesQuery {
  return { query: "services", environment };
}

/** The Namespace an Environment runs in: how runtime evidence names its Services (`NAMESPACE/PRIVATE_DNS`). */
export function namespaceQuery(environment: EnvironmentRef): { query: "namespace" } & NamespaceQuery {
  return { query: "namespace", environment };
}

/** What the next Deploy changes in an Environment: the pink trail on its canvas and drawers. */
export function diffQuery(environment: EnvironmentRef): { query: "diff" } & DiffQuery {
  return { query: "diff", environment };
}

/** An Environment's automatic deploy rule, beside the Saved settings a new approval of it would pin. */
export function ruleQuery(environment: EnvironmentRef): { query: "rule" } & RuleQuery {
  return { query: "rule", environment };
}

export function domainsQuery(environment: EnvironmentRef): { query: "domains" } & DomainsQuery {
  return { query: "domains", environment, service: null };
}

export function volumesQuery(environment: EnvironmentRef): { query: "volumes" } & VolumesQuery {
  return { query: "volumes", environment };
}

/** An Environment's Configs with their files (no text) and where Services mount them: the canvas's trays and nodes. */
export function configsQuery(environment: EnvironmentRef): { query: "configs" } & ConfigsQuery {
  return { query: "configs", environment };
}

export function configQuery(environment: EnvironmentRef, config: string): { query: "config" } & ConfigItemQuery {
  return { query: "config", environment, config };
}

/** The order Git builds run in for the Organization's Servers: the Builds settings. */
export function buildOrderQuery() {
  return { query: "build_order" } as const;
}

export function historyQuery(environment: EnvironmentRef, limit: number | null = null): Extract<ConfigQuery, { query: "history" }> {
  return limit === null ? { query: "history", environment } : { query: "history", environment, limit };
}

/** What taking one Saved version's `action` (or one `change` of it) would stage. */
export function historyPreviewQuery(environment: EnvironmentRef, revision: number, action: HistoryAction, change?: string): Extract<ConfigQuery, { query: "history_preview" }> {
  return { query: "history_preview", environment, revision, action, change };
}

export function projectsQuery(): { query: "projects" } & ProjectsQuery {
  return { query: "projects" };
}

export function trashQuery(): { query: "trash" } & TrashQuery {
  return { query: "trash" };
}

/** A Project's Environments: which is the Default, what each was copied from, and any removal from the Servers. */
export function environmentsQuery(project: string): { query: "environments" } & EnvironmentsQuery {
  return { query: "environments", project };
}

/** The Volumes whose data taking the Environment off the Servers deletes. */
export function removalsQuery(environment: EnvironmentRef): { query: "removals" } & RemovalsQuery {
  return { query: "removals", environment, remove: true };
}

export function deploymentQuery(id: string): { query: "deployment" } & DeploymentQuery {
  return { query: "deployment", id };
}

export function buildLogQuery(deployment: string, service: string): { query: "build_log" } & BuildLogQuery {
  return { query: "build_log", deployment, service };
}

/** What a Sync from `from` into `into` (by name) would carry, when the Store lands it: the Sync dialog's rows. */
export function syncQuery(from: EnvironmentRef, into: string): { query: "sync" } & SyncQuery {
  return { query: "sync", from, into: { project: from.project, environment: into } };
}

/** Plans a template install in `query.environment` (atomic Batch, secret slots, canvas groups, post-batch custom domains). */
export function templatePlanQuery(query: TemplatePlanQuery): { query: "template_plan" } & TemplatePlanQuery {
  return { query: "template_plan", ...query };
}
