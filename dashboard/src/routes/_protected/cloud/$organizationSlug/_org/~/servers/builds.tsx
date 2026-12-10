import { Suspense } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { streamRemote } from "#/collections/route-data";
import { DashboardPage } from "#/components/dashboard-page";
import { Skeleton } from "#/components/ui/skeleton";
import { clusterScopeOf, useClusterScope } from "#/modules/cluster/cluster-scope";
import { buildOrderQuery } from "#/modules/config-store/store-view.queries";
import { prefetchRemoteWithStoreViews } from "#/modules/config-store/store.route-data";
import { githubBuildRepositoriesQueryOptions, githubWebQueryOptions } from "#/modules/github/github.queries";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { runtimeSnapshotQueryOptions } from "#/modules/runtime/runtime-snapshot.queries";
import { BuildsSettings } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/builds-settings";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/servers/builds")({
  staticData: { section: "servers" },
  loader: ({ params, context }) => {
    const { organizationSlug } = clusterScopeOf(params);
    // GitHub workflow checks call GitHub per repository; stream them so they never hold SSR HTML.
    streamRemote(context, githubBuildRepositoriesQueryOptions(organizationSlug));
    return prefetchRemoteWithStoreViews(context, organizationSlug, [buildOrderQuery()],
      runtimeSnapshotQueryOptions(organizationSlug),
      githubWebQueryOptions(),
      organizationMembersQueryOptions(organizationSlug));
  },
  component: RouteComponent,
});

function RouteComponent() {
  const { organizationSlug } = useClusterScope();
  return (
    <DashboardPage width="content" title="Builds">
      <Suspense fallback={<BuildsPending />}>
        <BuildsSettings organizationSlug={organizationSlug} />
      </Suspense>
    </DashboardPage>
  );
}

function BuildsPending() {
  return (
    <div aria-hidden="true" className="flex flex-col gap-6">
      <div className="flex flex-col gap-2">
        <Skeleton className="h-4 w-32" />
        <Skeleton className="h-14 w-full rounded-lg" />
      </div>
      <div className="flex flex-col gap-2">
        <Skeleton className="h-4 w-28" />
        <Skeleton className="h-14 w-full rounded-lg" />
        <Skeleton className="h-14 w-full rounded-lg" />
      </div>
    </div>
  );
}
