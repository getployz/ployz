import { useDeferredValue, useState } from "react";
import { Link, createFileRoute, redirect } from "@tanstack/react-router";
import { PlusIcon, SearchIcon } from "lucide-react";
import { DashboardPage } from "#/components/dashboard-page";
import { RouteErrorAlert } from "#/components/route-error-alert";
import { prefetchStoreViews, requireStoreProjects } from "#/modules/config-store/store.route-data";
import { buttonVariants } from "#/components/ui/button-variants";
import {
  Card,
  CardContent,
  CardHeader,
} from "#/components/ui/card";
import { InputGroup, InputGroupAddon, InputGroupInput, InputGroupText } from "#/components/ui/input-group";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { namespaceQuery, projectsQuery, requireView, servicesQuery, useStoreView, useStoreViews } from "#/modules/config-store/store-view.queries";
import { useRuntimeServices } from "#/modules/runtime/services-online";
import { Skeleton } from "#/components/ui/skeleton";
import { ENVIRONMENT_INDEX_ROUTE_TO } from "#/lib/environment-routes";
import { ProjectCard } from "../-components/project-card";

const NEW_PROJECT_ROUTE_TO = "/cloud/$organizationSlug/new";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/")({
  staticData: { section: "projects" },
  loader: async ({ params, context }) => {
    const projects = await requireStoreProjects(context, params.organizationSlug);
    if (projects.length === 0) throw redirect({ to: NEW_PROJECT_ROUTE_TO, params: { organizationSlug: params.organizationSlug } });
    // Each card draws its Default Environment's Services, and counts those online in its Namespace.
    await prefetchStoreViews(context, params.organizationSlug, ...projects.flatMap((project) => {
      const environment = { project: project.name, environment: project.default_environment };
      return [servicesQuery(environment), namespaceQuery(environment)];
    }));
  },
  pendingComponent: ProjectsPending,
  errorComponent: ProjectsError,
  component: RouteComponent,
});

function ProjectsPending() {
  return (
    <DashboardPage width="content" title="Projects">
      <div className="flex items-center justify-between gap-3">
        <Skeleton className="h-9 w-full max-w-md" />
        <Skeleton className="h-9 w-28" />
      </div>
      <ProjectsGridPending />
    </DashboardPage>
  );
}

function ProjectsGridPending() {
  return (
      <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-3" aria-label="Loading projects">
        {Array.from({ length: 3 }, (_, index) => (
          <Card key={index}>
            <CardHeader>
              <Skeleton className="h-5 w-36" />
            </CardHeader>
            <CardContent><Skeleton className="h-56 w-full" /></CardContent>
          </Card>
        ))}
      </div>
  );
}

function ProjectsError() {
  return (
    <DashboardPage width="content" title="Projects">
      <RouteErrorAlert
        title="Projects couldn’t load"
        description="The project list is unavailable right now. Try loading it again."
      />
    </DashboardPage>
  );
}

function CreateProjectButton({
  organizationSlug,
}: {
  organizationSlug: string;
}) {
  return (
    <Link
      to={NEW_PROJECT_ROUTE_TO}
      params={{ organizationSlug }}
      className={buttonVariants({ variant: "ink" })}
    >
      <PlusIcon data-icon="inline-start" />
      New project
    </Link>
  );
}

function RouteComponent() {
  const { organizationSlug } = Route.useParams();
  const [query, setQuery] = useState("");
  const deferredQuery = useDeferredValue(query);

  return (
    <DashboardPage width="content" title="Projects" actions={<CreateProjectButton organizationSlug={organizationSlug} />}>
      <div className="w-full sm:max-w-xs">
        <section aria-label="Projects controls">
          <InputGroup>
            <InputGroupInput
              aria-label="Search projects"
              placeholder="Search projects"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
            <InputGroupAddon align="inline-start">
              <InputGroupText>
                <SearchIcon />
              </InputGroupText>
            </InputGroupAddon>
          </InputGroup>
        </section>
      </div>
      <StoreProjectsGrid organizationSlug={organizationSlug} query={deferredQuery} />
    </DashboardPage>
  );
}

/** The Config Store's Projects, each opening its Default Environment, drawn with that Environment's Services. */
function StoreProjectsGrid({ organizationSlug, query }: { organizationSlug: string; query: string }) {
  const projects = requireView(useStoreView(organizationSlug, projectsQuery())).projects;
  const normalizedQuery = query.trim().toLowerCase();
  const filtered = normalizedQuery ? projects.filter((project) => project.name.includes(normalizedQuery)) : projects;
  if (filtered.length === 0) return <NoMatchingProjects query={query} />;
  return (
    <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
      {filtered.map((project) => (
        <Link key={project.id} to={ENVIRONMENT_INDEX_ROUTE_TO}
          params={{ organizationSlug, projectSlug: project.name, environmentSlug: project.default_environment }}
          className="group/project block min-w-0 rounded-xl outline-none focus-visible:ring-3 focus-visible:ring-ring">
          <StoreProjectCard organizationSlug={organizationSlug} project={project.name} environment={project.default_environment} />
        </Link>
      ))}
    </div>
  );
}

function StoreProjectCard({ organizationSlug, project, environment }: { organizationSlug: string; project: string; environment: string }) {
  const [listed, namespace] = useStoreViews(organizationSlug,
    [servicesQuery({ project, environment }), namespaceQuery({ project, environment })] as const);
  const services = listed.ok ? listed.value.services : [];
  const { runtimeServices, runtimeStatus, unconfirmed } = useRuntimeServices(organizationSlug);
  // Runtime evidence names a Service by its Namespace and Private DNS.
  return <ProjectCard name={project} runtimeServices={runtimeServices} runtimeStatus={namespace.ok ? runtimeStatus : "unavailable"} unconfirmed={unconfirmed} environment={{
    name: environment, namespace: namespace.ok ? namespace.value.namespace : "",
    services: services.map((service) => ({ id: service.id, name: service.name, slug: service.private_dns, config: { source: { type: service.source } } })),
  }} />;
}

function NoMatchingProjects({ query }: { query: string }) {
  return (
    <Empty variant="no-results">
      <EmptyHeader>
        <EmptyTitle>No matching projects</EmptyTitle>
        <EmptyDescription>
          No projects match “{query.trim()}”.
        </EmptyDescription>
      </EmptyHeader>
    </Empty>
  );
}
