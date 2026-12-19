import { Suspense, type ReactNode } from "react";
import { shortSha } from "#/lib/short-sha";
import { Link, useLoaderData, useNavigate, useParams } from "@tanstack/react-router";
import { DeploymentStatusIcon } from "#/components/deployment-status-icon";
import { ListRowSkeletons, ShowMore } from "./show-more";
import { Empty, EmptyDescription } from "#/components/ui/empty";
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemTitle } from "#/components/ui/item";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Skeleton } from "#/components/ui/skeleton";
import { admission, deploymentLabel, deploymentLight, deploymentStatusLabel, deploysLabel, shippedService, stagedByLabel, uploadLabel } from "#/modules/config-store/store-deployments";
import { RelativeTime } from "#/components/relative-time";
import { requireView, servicesQuery, useStoreDeployments, useStoreView } from "#/modules/config-store/store-view.queries";
import { DashboardPage } from "#/components/dashboard-page";
import { deploymentDestination, type RunOrigin } from "#/modules/config-store/deployments/run-search";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { type ServiceListing } from "#/modules/config-store/store-view-types";

/** The Config Store's Deployments of the Environment, the CLI's and this dashboard's alike. */
export function DeploymentsList({ service }: { service: string | null }) {
  return (
    <DashboardPage width="content" title="Deployments">
      <Suspense fallback={<DeploymentsListPending />}>
        <DeploymentsListBody service={service} />
      </Suspense>
    </DashboardPage>
  );
}

function DeploymentsListPending() {
  return (
    <div className="flex flex-col gap-3">
      <Skeleton className="h-8 w-32" />
      <ListRowSkeletons />
    </div>
  );
}

function DeploymentsListBody({ service }: { service: string | null }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const { store } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const services = requireView(useStoreView(params.organizationSlug, servicesQuery(store))).services;
  const navigate = useNavigate();
  const items = [{ value: null, label: "All services" }, ...services.map((node) => ({ value: node.id, label: node.name }))];

  return (
    <div className="flex flex-col gap-3">
      <Select items={items} value={service}
        onValueChange={(next) => void navigate({ to: ".", search: { service: next ?? undefined }, replace: true })}>
        <SelectTrigger size="sm" aria-label="Service"><SelectValue /></SelectTrigger>
        <SelectContent>
          {items.map((item) => <SelectItem key={item.value} value={item.value}>{item.label}</SelectItem>)}
        </SelectContent>
      </Select>
      <nav aria-label="Deployments">
        <ItemGroup className="gap-1">
          <Suspense fallback={<ListRowSkeletons />}>
            <StoreDeploymentRows service={services.find((candidate) => candidate.id === service) ?? null} />
          </Suspense>
        </ItemGroup>
      </nav>
    </div>
  );
}

/**
 * Store Deployments newest first, a page at a time. Narrowed to a Service, the ones that shipped it: every full
 * Deploy, and targeted ones that named it or a Service referencing it. Each opens its Run on that Service's job,
 * carrying `origin` for its back.
 */
// ponytail: filters loaded pages by the name the Service had when admitted; a renamed Service loses older rows, and a
// page can filter to nothing (Show more still loads the next). A Store query by Service when that matters.
export function StoreDeploymentRows({ service, origin }: { service: ServiceListing | null; origin?: RunOrigin }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const { store } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const { data, hasNextPage, isFetchingNextPage, fetchNextPage } = useStoreDeployments(params.organizationSlug, store);
  const deployments = data.pages.flatMap((page) => page.deployments)
    .filter((deployment) => !service || shippedService(deployment, service.name));
  return <Rows hasMore={hasNextPage} loading={isFetchingNextPage} onShowMore={() => void fetchNextPage()}>
    {deployments.map((deployment) => {
      const { by, at } = admission(deployment);
      const detail = uploadLabel(deployment)
        ?? [deploysLabel(deployment), by && `by ${by}`, stagedByLabel(deployment.staged_by, by), deployment.push && shortSha(deployment.push.head)].filter(Boolean).join(" · ");
      return (
        <Item key={deployment.id} size="sm" render={<Link {...deploymentDestination(params, deployment.id, { job: service?.id, origin })} />}>
          <ItemContent className="min-w-0">
            <ItemTitle className="w-full"><span className="truncate">{deployment.message ? `${deploymentLabel(deployment)} · ${deployment.message}` : `Deployment ${deploymentLabel(deployment)}`}</span></ItemTitle>
            <ItemDescription className="flex items-center gap-1.5 whitespace-nowrap [&_svg]:size-3.5">
              <DeploymentStatusIcon status={deploymentLight(deployment)} />{deploymentStatusLabel(deployment)}
              {detail ? <>{" · "}<span className="truncate">{detail}</span></> : null}
            </ItemDescription>
          </ItemContent>
          {at ? <ItemActions className="text-sm text-muted-foreground"><RelativeTime date={at} /></ItemActions> : null}
        </Item>
      );
    })}
  </Rows>;
}

function Rows({ children, hasMore, loading, onShowMore }: { children: ReactNode[]; hasMore: boolean; loading: boolean; onShowMore: () => void }) {
  return <>
    {children.length === 0 ? <Empty variant="placeholder"><EmptyDescription>No deployments yet</EmptyDescription></Empty> : children}
    <ShowMore hasMore={hasMore} loading={loading} onShowMore={onShowMore} />
  </>;
}
