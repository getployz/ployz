import { environmentManager, type FetchQueryOptions } from "@tanstack/react-query";
import { notFound } from "@tanstack/react-router";
import type { EnvironmentRef } from "@ployz/sdk";
import { prefetchRemote, prefetchRemotePages, scopeOf, streamRemote, type RouteDataContext } from "#/collections/route-data";
import type { AwaitableQuery, ClusterQuery } from "./cluster-queries";
import { canvasQuery, configQuery, environmentsQuery, namespaceQuery, projectsQuery, requireView, seedStoreViews, servicesQuery, storeDeploymentsOptions, storeViewOptions } from "./store-view.queries";

/** The Organization's Projects in the Config Store. */
export async function requireStoreProjects(context: RouteDataContext, organizationSlug: string) {
  return requireView(await context.queryClient.ensureQueryData(storeViewOptions(organizationSlug, scopeOf(context), projectsQuery()))).projects;
}

/**
 * Prefetches the Organization's Projects and each Project's Default Environment Services + Namespace.
 * Awaits on SSR (returning the Projects so empty Orgs redirect before render); fires in the background on client navigation.
 */
export async function prefetchStoreProjectsWithDefaults(context: RouteDataContext, organizationSlug: string) {
  const scope = scopeOf(context);
  const prefetchDefaults = (projects: Awaited<ReturnType<typeof requireStoreProjects>>) => {
    if (projects.length === 0) return;
    return seedStoreViews(organizationSlug, scope, projects.flatMap((project) => {
      const environment = { project: project.name, environment: project.default_environment };
      return [servicesQuery(environment), namespaceQuery(environment)];
    }));
  };
  if (environmentManager.isServer()) {
    const projects = await requireStoreProjects(context, organizationSlug);
    await prefetchDefaults(projects);
    return projects;
  }
  const ready = context.queryClient.ensureQueryData(storeViewOptions(organizationSlug, scope, projectsQuery()))
    .then((result) => (result.ok ? prefetchDefaults(result.value.projects) : undefined));
  void ready.catch(() => {});
  return undefined;
}

/** The Config Store Environment a route names by its Project's name and its own; not found otherwise. */
export async function requireStoreEnvironment(context: RouteDataContext,
  input: { organizationSlug: string; projectSlug: string; environmentSlug: string }) {
  const result = await context.queryClient.ensureQueryData(
    storeViewOptions(input.organizationSlug, scopeOf(context), environmentsQuery(input.projectSlug)));
  const environment = result.ok ? result.value.environments.find((row) => row.name === input.environmentSlug) : undefined;
  if (!environment) throw notFound();
  return environment;
}

/** `prefetchStoreViews` and the page's other Remote Reads, all started together. */
export async function prefetchRemoteWithStoreViews(context: RouteDataContext, organizationSlug: string, queries: AwaitableQuery[],
  ...reads: Array<Pick<FetchQueryOptions, "queryKey">>) {
  const ready = Promise.all([
    seedStoreViews(organizationSlug, scopeOf(context), queries),
    ...reads.map((options) => context.queryClient.prefetchQuery(options)),
  ]);
  if (environmentManager.isServer()) await ready;
}

/** `prefetchRemote` for Config Store views, started together (batched when 2+ views are uncached). */
export async function prefetchStoreViews(context: RouteDataContext, organizationSlug: string, ...queries: AwaitableQuery[]) {
  const ready = seedStoreViews(organizationSlug, scopeOf(context), queries);
  if (environmentManager.isServer()) await ready;
}

/** `streamRemote` for Config Store views that wait on the Cluster: the only way a loader starts one. */
export function streamStoreViews(context: RouteDataContext, organizationSlug: string, ...queries: ClusterQuery[]) {
  streamRemote(context, ...queries.map((query) => storeViewOptions(organizationSlug, scopeOf(context), query)));
}

/**
 * An Environment page's reads, started together: Store `queries`, the first page of its Deployments (the canvas's
 * in-flight ones, the Deployments list), and its other Remote Reads.
 */
export async function prefetchStoreEnvironment(context: RouteDataContext, organizationSlug: string, environment: EnvironmentRef,
  queries: AwaitableQuery[], ...reads: Array<Pick<FetchQueryOptions, "queryKey">>) {
  await Promise.all([
    prefetchRemoteWithStoreViews(context, organizationSlug, queries, ...reads),
    prefetchRemotePages(context, storeDeploymentsOptions(organizationSlug, scopeOf(context), environment)),
  ]);
}

/**
 * Resolves the Environment while starting its Store and Remote reads in parallel, so navigation
 * does not waterfall `canvas` or `deployments` behind the `environments` lookup.
 */
export async function requireStoreEnvironmentWith(
  context: RouteDataContext,
  input: { organizationSlug: string; projectSlug: string; environmentSlug: string },
  queries: AwaitableQuery[],
  ...reads: Array<Pick<FetchQueryOptions, "queryKey">>
) {
  const store = { project: input.projectSlug, environment: input.environmentSlug };
  const prefetched = prefetchStoreEnvironment(context, input.organizationSlug, store, queries, ...reads);
  try {
    const environment = await requireStoreEnvironment(context, input);
    await prefetched;
    return environment;
  } catch (error) {
    void prefetched.catch(() => {});
    throw error;
  }
}

/**
 * A resource drawer's reads: if `resourceId` names a Config, prefetch only its files; otherwise prefetch the Volume
 * drawer's reads (`volumeReads`), so Config drawers never fetch Volume or member reads.
 */
export async function prefetchStoreResource(
  context: RouteDataContext,
  organizationSlug: string,
  environment: EnvironmentRef,
  resourceId: string,
  ...volumeReads: Array<Pick<FetchQueryOptions, "queryKey">>
) {
  const scope = scopeOf(context);
  const ready = context.queryClient.ensureQueryData(storeViewOptions(organizationSlug, scope, canvasQuery(environment))).then((result) => {
    const config = result.ok ? result.value.configs.configs.find((candidate) => candidate.id === resourceId) : undefined;
    if (config) return context.queryClient.prefetchQuery(storeViewOptions(organizationSlug, scope, configQuery(environment, `@${config.id}`)));
    return prefetchRemote(context, ...volumeReads);
  // The drawer fetches the same reads itself when this prefetch fails.
  }).catch(() => {});
  if (environmentManager.isServer()) await ready;
}
