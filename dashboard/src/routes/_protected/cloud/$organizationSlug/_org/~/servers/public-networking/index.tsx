import { Suspense } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { BookOpenIcon } from "lucide-react";
import { prefetchRemote } from "#/collections/route-data";
import { DashboardPage } from "#/components/dashboard-page";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { docsUrl } from "#/lib/docs";
import { clusterScopeOf, useClusterScope } from "#/modules/cluster/cluster-scope";
import { clusterIngressQueryOptions, publicAddressesQueryOptions } from "#/modules/ingress/doors.queries";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { PublicNetworking } from "../-components/public-networking";

export const PUBLIC_NETWORKING_DOCS = docsUrl("/docs/services/domains");

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/servers/public-networking/")({
  staticData: { section: "servers" },
  loader: ({ params, context }) => {
    const { organizationSlug } = clusterScopeOf(params);
    return prefetchRemote(context, clusterIngressQueryOptions(organizationSlug), publicAddressesQueryOptions(organizationSlug),
      organizationMembersQueryOptions(organizationSlug));
  },
  component: RouteComponent,
});

function RouteComponent() {
  const scope = useClusterScope();
  return (
    <DashboardPage width="content" title="Public networking" actions={(
      <Button variant="ghost" size="sm" nativeButton={false} render={<a href={PUBLIC_NETWORKING_DOCS} target="_blank" rel="noreferrer" />}>
        <BookOpenIcon data-icon="inline-start" />How it works
      </Button>
    )}>
      <Suspense fallback={<PublicNetworkingPending />}>
        <PublicNetworking scope={scope} />
      </Suspense>
    </DashboardPage>
  );
}

function PublicNetworkingPending() {
  return (
    <div aria-hidden className="flex flex-col gap-6">
      {[0, 1].map((section) => (
        <div key={section} className="flex flex-col gap-3 rounded-xl border p-4">
          <Skeleton className="h-5 w-44" />
          <Skeleton className="h-10 w-full" />
        </div>
      ))}
    </div>
  );
}
