import { Suspense } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { prefetchRemote } from "#/collections/route-data";
import { DashboardPage } from "#/components/dashboard-page";
import { Skeleton } from "#/components/ui/skeleton";
import { clusterScopeOf, useClusterScope } from "#/modules/cluster/cluster-scope";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { runtimeSnapshotQueryOptions } from "#/modules/runtime/runtime-snapshot.queries";
import { BuildsSettings } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/builds-settings";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/servers/builds")({
  staticData: { section: "servers" },
  loader: ({ params, context }) => {
    const { organizationSlug } = clusterScopeOf(params);
    return prefetchRemote(context, runtimeSnapshotQueryOptions(organizationSlug), organizationMembersQueryOptions(organizationSlug));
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
