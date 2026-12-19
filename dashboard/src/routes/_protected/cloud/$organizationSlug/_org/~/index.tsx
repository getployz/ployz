import { createFileRoute, Link } from "@tanstack/react-router";
import { DashboardPage } from "#/components/dashboard-page";
import { getDashboardDestination } from "#/components/shell/dashboard-navigation-model";
import { buttonVariants } from "#/components/ui/button-variants";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { Skeleton } from "#/components/ui/skeleton";
import { ConnectGate } from "#/modules/live-cluster/ui/connect-gate";
import { useLivePlaces } from "#/modules/live-cluster/places";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/")({
  staticData: { section: "projects" },
  component: RouteComponent,
});

function RouteComponent() {
  const { organizationSlug } = Route.useParams();
  return (
    <DashboardPage width="content" title="Projects"
      actions={<Link to="/cloud/$organizationSlug/new" params={{ organizationSlug }} className={buttonVariants({ variant: "outline" })}>New project</Link>}>
      <ConnectGate><Projects organizationSlug={organizationSlug} /></ConnectGate>
    </DashboardPage>
  );
}

/** Each Project the Servers run a Service in, with its Environments: read from the Servers, never stored. */
function Projects({ organizationSlug }: { organizationSlug: string }) {
  const { projects, isPending, complete } = useLivePlaces();
  if (isPending) return <div className="grid gap-3 sm:grid-cols-2"><Skeleton className="h-24" /><Skeleton className="h-24" /></div>;
  if (projects.length === 0) {
    return (
      <Empty>
        <EmptyHeader>
          <EmptyTitle>No projects yet</EmptyTitle>
          <EmptyDescription>A project shows here once a service runs in it.</EmptyDescription>
        </EmptyHeader>
      </Empty>
    );
  }
  return (
    <div className="flex flex-col gap-3">
      {!complete ? <p className="text-sm text-warning">Not every server answered. A project there may be missing.</p> : null}
      <ul className="grid gap-3 sm:grid-cols-2">
        {projects.map((project) => (
          <li key={project.name} className="flex flex-col gap-2 rounded-lg border p-4">
            <h2 className="text-base font-semibold">{project.name}</h2>
            <ul className="flex flex-wrap gap-2">
              {project.environments.map((environment) => (
                <li key={environment}>
                  <Link className={buttonVariants({ variant: "secondary", size: "sm" })}
                    {...getDashboardDestination({ kind: "environment", organizationSlug, projectSlug: project.name, environmentSlug: environment }, "architecture")}>
                    {environment}
                  </Link>
                </li>
              ))}
            </ul>
          </li>
        ))}
      </ul>
    </div>
  );
}
