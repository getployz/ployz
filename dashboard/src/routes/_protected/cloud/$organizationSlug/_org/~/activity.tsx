import { Suspense } from "react";
import { createFileRoute } from "@tanstack/react-router";
import type { ActivityEvent } from "@ployz/sdk";
import { prefetchRemotePages } from "#/collections/route-data";
import { DashboardPage } from "#/components/dashboard-page";
import { RelativeTime } from "#/components/relative-time";
import { RouteErrorAlert } from "#/components/route-error-alert";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemTitle } from "#/components/ui/item";
import { activityOptions, useActivity } from "#/modules/activity/activity.queries";
import { ListRowSkeletons, ShowMore } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/show-more";

/** Activity: crashes, healthcheck changes, Deployments and Servers joining or leaving, newest first. */
export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/activity")({
  staticData: { section: "activity" },
  loader: ({ params, context }) => prefetchRemotePages(context, activityOptions(params.organizationSlug)),
  errorComponent: () => (
    <DashboardPage width="content" title="Activity">
      <RouteErrorAlert title="Activity couldn’t load" description="Try loading the page again." />
    </DashboardPage>
  ),
  component: RouteComponent,
});

const KIND_LABEL = {
  crash: "Crash",
  health: "Health",
  deployment: "Deploy",
  server: "Server",
} satisfies Record<ActivityEvent["kind"], string>;

function RouteComponent() {
  return (
    <DashboardPage width="content" title="Activity">
      <ItemGroup className="gap-1">
        <Suspense fallback={<ListRowSkeletons />}><ActivityRows /></Suspense>
      </ItemGroup>
    </DashboardPage>
  );
}

function ActivityRows() {
  const { organizationSlug } = Route.useParams();
  const { data, hasNextPage, isFetchingNextPage, fetchNextPage } = useActivity(organizationSlug);
  const events = data.pages.flatMap((page) => page.events);
  if (events.length === 0) {
    return (
      <Empty variant="placeholder">
        <EmptyHeader>
          <EmptyTitle>No activity yet</EmptyTitle>
          <EmptyDescription>Deploys, crashes, healthcheck changes and servers joining or leaving show up here.</EmptyDescription>
        </EmptyHeader>
      </Empty>
    );
  }
  return <>
    {events.map((event, index) => {
      const where = [
        KIND_LABEL[event.kind],
        event.server,
        event.environment,
        event.service,
        event.deployment === null ? null : `#${event.deployment}`,
      ].filter(Boolean).join(" · ");
      return (
        <Item key={`${event.at}-${index}`} size="sm">
          <ItemContent className="min-w-0">
            <ItemTitle className="w-full"><span className="truncate">{[event.actor ? `${event.text} by ${event.actor}` : event.text, event.staged_by && `staged by ${event.staged_by}`].filter(Boolean).join(" · ")}</span></ItemTitle>
            <ItemDescription className="truncate">{where}</ItemDescription>
          </ItemContent>
          <ItemActions className="text-sm text-muted-foreground"><RelativeTime date={new Date(event.at * 1000)} /></ItemActions>
        </Item>
      );
    })}
    <ShowMore hasMore={hasNextPage} loading={isFetchingNextPage} onShowMore={() => void fetchNextPage()} />
  </>;
}
