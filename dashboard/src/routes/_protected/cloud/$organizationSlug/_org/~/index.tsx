import { createFileRoute } from "@tanstack/react-router";
import { DashboardPage } from "#/components/dashboard-page";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "#/components/ui/empty";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/")({
  staticData: { section: "projects" },
  component: RouteComponent,
});

function RouteComponent() {
  return (
    <DashboardPage width="content" title="Projects">
      <Empty>
        <EmptyHeader>
          <EmptyTitle>Projects aren’t in the dashboard yet</EmptyTitle>
          <EmptyDescription>Deploy and change them with ployz on your servers. Servers, monitoring and billing work here as before.</EmptyDescription>
        </EmptyHeader>
      </Empty>
    </DashboardPage>
  );
}
