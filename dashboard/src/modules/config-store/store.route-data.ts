import { environmentManager, type FetchQueryOptions } from "@tanstack/react-query";
import { notFound } from "@tanstack/react-router";
import type { EnvironmentRef } from "@ployz/sdk";
import { prefetchRemote, type RouteDataContext } from "#/collections/route-data";
import type { AwaitableQuery } from "./cluster-queries";
import type { StoreViewOf } from "./store.contract";

type Projects = StoreViewOf<{ query: "projects" }>["projects"];
type Environment = StoreViewOf<{ query: "environments"; project: string }>["environments"][number];

/** The Organization's Projects: none, until Servers serve them to the dashboard directly. */
export async function requireStoreProjects(_context: RouteDataContext, _organizationSlug: string): Promise<Projects> {
  return [];
}

/** The Environment a route names: none is found until Servers serve them to the dashboard directly. */
export async function requireStoreEnvironment(_context: RouteDataContext,
  _input: { organizationSlug: string; projectSlug: string; environmentSlug: string }): Promise<Environment> {
  throw notFound();
}

/** The page's Remote Reads, started together. */
export async function prefetchRemoteWithStoreViews(context: RouteDataContext, _organizationSlug: string, _queries: AwaitableQuery[],
  ...reads: Array<Pick<FetchQueryOptions, "queryKey">>) {
  const ready = Promise.all(reads.map((options) => context.queryClient.prefetchQuery(options)));
  if (environmentManager.isServer()) await ready;
}

export async function requireStoreEnvironmentWith(
  context: RouteDataContext,
  input: { organizationSlug: string; projectSlug: string; environmentSlug: string },
  _queries: AwaitableQuery[],
  ..._reads: Array<Pick<FetchQueryOptions, "queryKey">>
) {
  return requireStoreEnvironment(context, input);
}

export async function prefetchStoreResource(
  context: RouteDataContext,
  _organizationSlug: string,
  _environment: EnvironmentRef,
  _resourceId: string,
  ...volumeReads: Array<Pick<FetchQueryOptions, "queryKey">>
) {
  await prefetchRemote(context, ...volumeReads);
}
