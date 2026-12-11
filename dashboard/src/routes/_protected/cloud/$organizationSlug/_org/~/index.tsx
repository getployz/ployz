import { Suspense, useDeferredValue, useEffect, useState } from "react";
import { Link, Navigate, createFileRoute, redirect, useNavigate } from "@tanstack/react-router";
import { Effect, Option, Schema } from "effect";
import { PlusIcon, SearchIcon } from "lucide-react";
import { DashboardPage } from "#/components/dashboard-page";
import { RouteErrorAlert } from "#/components/route-error-alert";
import { prefetchStoreProjectsWithDefaults } from "#/modules/config-store/store.route-data";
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
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { readStored, writeStored } from "#/hooks/use-stored-state";
import { sortProjects, PROJECT_SORTS, ProjectSort } from "#/modules/config-store/project-order";
import { ProjectCard } from "../-components/project-card";

const NEW_PROJECT_ROUTE_TO = "/cloud/$organizationSlug/new";
const SORT_KEY = "ployz:projects-sort";
const SORT_LABELS = { activity: "Recent activity", created: "Created", name: "Name (A–Z)" } as const satisfies Record<ProjectSort, string>;

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/")({
  validateSearch: Schema.toStandardSchemaV1(Schema.Struct({
    sort: Schema.optional(ProjectSort.pipe(Schema.catchDecoding(() => Effect.succeed(Option.none())))),
  })),
  staticData: { section: "projects" },
  loader: async ({ params, context }) => {
    const projects = await prefetchStoreProjectsWithDefaults(context, params.organizationSlug);
    if (projects && projects.length === 0) throw redirect({ to: NEW_PROJECT_ROUTE_TO, params: { organizationSlug: params.organizationSlug } });
  },
  pendingComponent: ProjectsPending,
  errorComponent: ProjectsError,
  component: RouteComponent,
});

function ProjectsPending() {
  return (
    <DashboardPage width="content" title="Projects" actions={<Skeleton className="h-9 w-28" />}>
      <div className="w-full sm:max-w-xs">
        <Skeleton className="h-9 w-full" />
      </div>
      <ProjectsGridPending />
    </DashboardPage>
  );
}

function ProjectsGridPending() {
  return (
    <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-3" aria-label="Loading projects">
      {Array.from({ length: 3 }, (_, index) => (
        <Card key={index} className="h-full">
          <CardHeader>
            <Skeleton className="h-5 w-36" />
          </CardHeader>
          <CardContent><Skeleton className="h-56 w-full rounded-lg" /></CardContent>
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
  const sort = useProjectSort();

  return (
    <DashboardPage width="content" title="Projects" actions={<CreateProjectButton organizationSlug={organizationSlug} />}>
      <section aria-label="Projects controls" className="flex items-center gap-2">
        <InputGroup className="sm:max-w-xs">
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
        <Select value={sort.value} onValueChange={(next) => { if (next !== null) sort.set(next); }}>
          <SelectTrigger aria-label="Sort projects" className="shrink-0">
            <SelectValue>{SORT_LABELS[sort.value]}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              {PROJECT_SORTS.map((value) => <SelectItem key={value} value={value} label={SORT_LABELS[value]}>{SORT_LABELS[value]}</SelectItem>)}
            </SelectGroup>
          </SelectContent>
        </Select>
      </section>
      <Suspense fallback={<ProjectsGridPending />}>
        <StoreProjectsGrid organizationSlug={organizationSlug} query={deferredQuery} sort={sort.value} />
      </Suspense>
    </DashboardPage>
  );
}

/** The order in `?sort=`, else the one this browser last picked, else recent activity first. */
function useProjectSort() {
  const { sort } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const value = sort ?? "activity";
  const set = (next: ProjectSort) => {
    writeStored(SORT_KEY, next);
    void navigate({ search: (prev) => ({ ...prev, sort: next }), replace: true });
  };
  useEffect(() => {
    if (sort !== undefined) return;
    const stored = Option.getOrNull(Schema.decodeUnknownOption(ProjectSort)(readStored(SORT_KEY)));
    if (stored !== null && stored !== "activity") void navigate({ search: (prev) => ({ ...prev, sort: stored }), replace: true });
  }, [sort, navigate]);
  return { value, set };
}

/** The Config Store's Projects, each opening its Default Environment, drawn with that Environment's Services. */
function StoreProjectsGrid({ organizationSlug, query, sort }: { organizationSlug: string; query: string; sort: ProjectSort }) {
  const projects = sortProjects(requireView(useStoreView(organizationSlug, projectsQuery())).projects, sort);
  if (projects.length === 0) return <Navigate to={NEW_PROJECT_ROUTE_TO} params={{ organizationSlug }} replace />;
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
