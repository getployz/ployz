import { Fragment, lazy, Suspense, useState, type ReactNode } from "react";
import { useLocation, useNavigate, useRouter } from "@tanstack/react-router";
import { ChevronsUpDownIcon, GitPullRequestIcon, LayersIcon, LayoutGridIcon, ListIcon, MoreHorizontalIcon, PlusIcon } from "lucide-react";
import type { PreviewRow } from "@ployz/sdk";
import {
  getDashboardDestination,
  getDashboardSectionLabel,
  type DashboardDestination,
  type DashboardScope,
} from "#/components/shell/dashboard-navigation-model";
import { useDashboardSection } from "#/components/shell/use-dashboard-section";
import { Breadcrumb, BreadcrumbItem, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "#/components/ui/breadcrumb";
import { Button } from "#/components/ui/button";
import { cn } from "#/lib/utils";
import { Popover, PopoverContent, PopoverTitle, PopoverTrigger } from "#/components/ui/popover";
import { Command, CommandGroup, CommandItem, CommandList, CommandSeparator } from "#/components/ui/command";
import { Skeleton } from "#/components/ui/skeleton";
import { Sheet, SheetContent, SheetTitle, SheetTrigger } from "#/components/ui/sheet";
import { PREVIEW_ROUTE_TO } from "#/lib/environment-routes";
import { prPlansQuery } from "#/modules/config-store/store-pull-requests";
import { previewsQuery } from "#/modules/previews/previews.contract";
import { environmentsQuery, projectsQuery, useCachedStoreRead } from "#/modules/config-store/store-view.queries";
import { sortProjects } from "#/modules/config-store/project-order";
import { storeEnvironmentNotes } from "#/modules/config-store/store-workspace";

type EnvironmentScope = Extract<DashboardScope, { kind: "environment" }>;

/**
 * On phones the path keeps its last two crumbs; the rest move into a "…" menu so the bar never wraps.
 * `flush` pulls a first crumb that is a ghost button out by its padding, so its text lines up with the bar's edge.
 */
export function Crumbs({ items, flush }: { items: ReactNode[]; flush?: boolean }) {
  const collapsed = items.slice(0, -2);
  // The bar outlives the page, and the crumbs in "…" navigate: each page starts it closed.
  const pathname = useLocation({ select: (location) => location.pathname });
  return (
    <Breadcrumb aria-label="Breadcrumb" className="min-w-0">
      <BreadcrumbList className="flex-nowrap">
        {collapsed.length ? <>
          <BreadcrumbItem className="min-wf-nav:hidden">
            <Popover key={pathname}>
              <PopoverTrigger render={<Button variant="ghost" size="icon-sm" aria-label="More breadcrumbs" title="More breadcrumbs" />}>
                <MoreHorizontalIcon />
              </PopoverTrigger>
              <PopoverContent align="start" className="w-auto">
                <PopoverTitle className="sr-only">More breadcrumbs</PopoverTitle>
                <div className="flex flex-col items-start gap-1">{collapsed}</div>
              </PopoverContent>
            </Popover>
          </BreadcrumbItem>
          <BreadcrumbSeparator className="min-wf-nav:hidden">/</BreadcrumbSeparator>
        </> : null}
        {items.map((item, index) => <Fragment key={index}>
          {/* The "…" menu brings its own separator, so the first visible crumb's is desktop-only too. */}
          {index > 0 ? <BreadcrumbSeparator className={index <= collapsed.length ? phonesHidden : undefined}>/</BreadcrumbSeparator> : null}
          <BreadcrumbItem className={cn("min-w-0 *:max-w-full *:truncate", index < collapsed.length && phonesHidden, flush && index === 0 && "min-wf-nav:-ml-2.5")}>{item}</BreadcrumbItem>
        </Fragment>)}
      </BreadcrumbList>
    </Breadcrumb>
  );
}

const PREVIEWS_INDEX_ROUTE_TO = "/cloud/$organizationSlug/$projectSlug/$environmentSlug/previews";

const phonesHidden = "hidden min-wf-nav:inline-flex";

export function CrumbTrigger({ label, name, current, className }: { label: string; name: string; current?: boolean; className?: string }) {
  return (
    <PopoverTrigger render={<Button variant={current ? "outline" : "ghost"} size="sm"
      aria-label={`${label}: ${name}`} title={name} className={cn("min-w-0 shrink", className)} />}>
      <span className="truncate">{name}</span>
      <ChevronsUpDownIcon data-icon="inline-end" />
    </PopoverTrigger>
  );
}

export function SwitcherLoading({ isPending, retry, children }: { isPending: boolean; retry?: () => void; children: ReactNode }) {
  if (isPending) return (
    <div role="status" aria-label="Loading" className="flex flex-col gap-2 p-2">
      <Skeleton className="h-7 w-full" /><Skeleton className="h-7 w-full" />
    </div>
  );
  if (retry) return <Button variant="ghost" onClick={retry}>Could not load projects. Retry</Button>;
  return children;
}

export function EnvironmentCrumbs({ scope }: { scope: EnvironmentScope }) {
  const section = useDashboardSection();
  return <Crumbs flush items={[
    <ProjectCrumb key="project" scope={scope} />,
    <EnvironmentCrumb key={`environment:${scope.projectSlug}/${scope.environmentSlug}`} scope={scope} />,
    ...section === "architecture" ? [] : [<BreadcrumbPage key="place" className="px-1 font-semibold">{getDashboardSectionLabel(section)}</BreadcrumbPage>],
  ]} />;
}

/** Chrome never waits on a Store view: pending until it's read, with a retry when it can't be. */
function useStoreEnvironments(scope: EnvironmentScope) {
  const { result, failed, refetch } = useCachedStoreRead(scope.organizationSlug, environmentsQuery(scope.projectSlug));
  const unread = result?.ok !== true;
  return { data: result?.ok ? result.value.environments : [], isPending: result === undefined && !failed, retry: unread && (failed || result !== undefined) ? refetch : undefined };
}

function ProjectCrumb({ scope }: { scope: EnvironmentScope }) {
  const [open, setOpen] = useState(false);
  const { result, failed, refetch } = useCachedStoreRead(scope.organizationSlug, open ? projectsQuery() : null);
  const projects = result?.ok ? sortProjects(result.value.projects, "activity") : [];
  const retry = result?.ok !== true && (failed || result !== undefined) ? refetch : undefined;
  const navigate = useNavigate();
  const router = useRouter();
  const section = useDashboardSection();
  const go = (destination: DashboardDestination) => { setOpen(false); void navigate(destination); };
  const preload = (destination: DashboardDestination) => { void router.preloadRoute(destination).catch(() => {}); };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <CrumbTrigger label="Project" name={scope.projectSlug} />
      <PopoverContent padding="none" align="start" className="w-[min(20rem,calc(100vw-2rem))]">
        <PopoverTitle className="sr-only">Switch project</PopoverTitle>
        <SwitcherLoading isPending={result === undefined && !failed} retry={retry}>
          <Command tabIndex={0} label="Projects" defaultValue={scope.projectSlug}>
            <CommandList className="max-h-[min(20rem,45dvh)]">
              <CommandGroup heading="Projects">
                {projects.map((candidate) => {
                  const destination = getDashboardDestination({ ...scope, projectSlug: candidate.name, environmentSlug: candidate.default_environment }, section);
                  return (
                    <CommandItem key={candidate.id} value={candidate.name} data-checked={candidate.name === scope.projectSlug}
                      aria-label={`${candidate.name}, opens ${candidate.default_environment}`}
                      onPointerEnter={() => preload(destination)}
                      onFocus={() => preload(destination)}
                      onSelect={() => go(destination)}>
                      <span className="flex-1 truncate">{candidate.name}</span>
                      <span className="truncate text-muted-foreground">{candidate.default_environment}</span>
                    </CommandItem>
                  );
                })}
              </CommandGroup>
              <CommandSeparator />
              <CommandGroup>
                <CommandItem value="all-projects"
                  onPointerEnter={() => preload(getDashboardDestination({ kind: "all", organizationSlug: scope.organizationSlug }, "projects"))}
                  onFocus={() => preload(getDashboardDestination({ kind: "all", organizationSlug: scope.organizationSlug }, "projects"))}
                  onSelect={() => go(getDashboardDestination({ kind: "all", organizationSlug: scope.organizationSlug }, "projects"))}>
                  <LayoutGridIcon />All projects
                </CommandItem>
              </CommandGroup>
            </CommandList>
          </Command>
        </SwitcherLoading>
      </PopoverContent>
    </Popover>
  );
}

/** The open pull requests of the repository Pull requests opens on, with their previews; none while unread or without one. */
function usePullRequests(scope: EnvironmentScope) {
  const plans = useCachedStoreRead(scope.organizationSlug, prPlansQuery(scope.projectSlug)).result;
  const all = plans?.ok ? plans.value.plans : [];
  const plan = all.find((candidate) => candidate.start_from === scope.environmentSlug) ?? all[0];
  const previews = useCachedStoreRead(scope.organizationSlug,
    plan ? previewsQuery({ project: scope.projectSlug, repository: plan.repository, number: null }) : null).result;
  return {
    repositoryId: plan ? String(plan.repository_id) : null,
    rows: previews?.ok ? previews.value.pull_requests.filter((row) => row.open) : [],
  };
}

const PREVIEW_STATE = {
  live: { dot: "bg-success", text: "Live" },
  deploying: { dot: "bg-info", text: "Deploying" },
  not_deployed: { dot: "bg-muted-foreground", text: "Not deployed" },
  closed: { dot: "bg-muted-foreground", text: "Closed" },
} satisfies Record<PreviewRow["preview"]["state"], { dot: string; text: string }>;

/**
 * Where the switcher goes: the Project's Environments, then its open pull requests, whose previews are copies of one.
 * `projects` adds the Projects first, for the phone sheet that stands in for both crumbs.
 */
function SwitcherCommand({ scope, projects, onPick, onCreate }: {
  scope: EnvironmentScope;
  projects: boolean;
  onPick: () => void;
  onCreate: () => void;
}) {
  const { data: environments, isPending, retry } = useStoreEnvironments(scope);
  const projectList = useCachedStoreRead(scope.organizationSlug, projects ? projectsQuery() : null).result;
  const pullRequests = usePullRequests(scope);
  const navigate = useNavigate();
  const router = useRouter();
  const section = useDashboardSection();
  const go = (to: () => Promise<void>) => { onPick(); void to(); };
  const params = { organizationSlug: scope.organizationSlug, projectSlug: scope.projectSlug, environmentSlug: scope.environmentSlug };
  const preload = (
    destination:
      | DashboardDestination
      | { to: typeof PREVIEW_ROUTE_TO; params: typeof params & { repositoryId: string; number: string } }
      | { to: typeof PREVIEWS_INDEX_ROUTE_TO; params: typeof params },
  ) => {
    void router.preloadRoute(destination).catch(() => {});
  };
  return (
    <SwitcherLoading isPending={isPending} retry={retry}>
      <Command tabIndex={0} label="Environments" defaultValue={scope.environmentSlug}>
        <CommandList className="max-h-[min(24rem,60dvh)]">
          {projects && projectList?.ok ? <>
            <CommandGroup heading="Projects">
              {sortProjects(projectList.value.projects, "activity").map((candidate) => {
                const destination = getDashboardDestination({ ...scope, projectSlug: candidate.name, environmentSlug: candidate.default_environment }, section);
                return (
                  <CommandItem key={candidate.id} value={`project:${candidate.name}`} data-checked={candidate.name === scope.projectSlug}
                    aria-label={`${candidate.name}, opens ${candidate.default_environment}`}
                    onPointerEnter={() => preload(destination)}
                    onFocus={() => preload(destination)}
                    onSelect={() => go(() => navigate(destination))}>
                    <LayoutGridIcon /><span className="flex-1 truncate">{candidate.name}</span>
                  </CommandItem>
                );
              })}
            </CommandGroup>
            <CommandSeparator />
          </> : null}
          <CommandGroup heading="Environments">
            {environments.map((environment) => {
              const notes = storeEnvironmentNotes(environment);
              const destination = getDashboardDestination({ ...scope, environmentSlug: environment.name }, section);
              return (
                <CommandItem key={environment.id} value={environment.name} data-checked={environment.name === scope.environmentSlug}
                  aria-label={[environment.name, ...notes].join(", ")}
                  onPointerEnter={() => preload(destination)}
                  onFocus={() => preload(destination)}
                  onSelect={() => go(() => navigate(destination))}>
                  <LayersIcon /><span className="flex-1 truncate">{environment.name}</span>
                  {notes.length > 0 && <span className="shrink-0 text-muted-foreground">{notes.join(", ")}</span>}
                </CommandItem>
              );
            })}
            <CommandItem value="new-environment" onSelect={onCreate}>
              <PlusIcon />New environment
            </CommandItem>
          </CommandGroup>
          {pullRequests.repositoryId === null ? null : <>
            <CommandSeparator />
            <CommandGroup heading="Pull requests">
              {pullRequests.rows.map((row) => {
                const state = PREVIEW_STATE[row.preview.state];
                const destination = { to: PREVIEW_ROUTE_TO, params: { ...params, repositoryId: pullRequests.repositoryId ?? "", number: String(row.number) } } as const;
                return (
                  <CommandItem key={row.number} value={`pull-request:${row.number}`} aria-label={`#${row.number} ${row.title}, ${state.text}`}
                    onPointerEnter={() => preload(destination)}
                    onFocus={() => preload(destination)}
                    onSelect={() => go(() => navigate(destination))}>
                    <GitPullRequestIcon />
                    <span className="flex-1 truncate"><span className="text-muted-foreground">#{row.number}</span> {row.title}</span>
                    <span className="flex shrink-0 items-center gap-1.5 text-muted-foreground">
                      <span aria-hidden="true" className={cn("size-2 rounded-full", state.dot)} />{state.text}
                    </span>
                  </CommandItem>
                );
              })}
              <CommandItem value="all-pull-requests"
                onPointerEnter={() => preload({ to: PREVIEWS_INDEX_ROUTE_TO, params })}
                onFocus={() => preload({ to: PREVIEWS_INDEX_ROUTE_TO, params })}
                onSelect={() => go(() => navigate({ to: PREVIEWS_INDEX_ROUTE_TO, params }))}>
                <ListIcon />All pull requests
              </CommandItem>
            </CommandGroup>
          </>}
          {projects ? <>
            <CommandSeparator />
            <CommandGroup>
              <CommandItem value="all-projects"
                onPointerEnter={() => preload(getDashboardDestination({ kind: "all", organizationSlug: scope.organizationSlug }, "projects"))}
                onFocus={() => preload(getDashboardDestination({ kind: "all", organizationSlug: scope.organizationSlug }, "projects"))}
                onSelect={() => go(() => navigate(getDashboardDestination({ kind: "all", organizationSlug: scope.organizationSlug }, "projects")))}>
                <LayoutGridIcon />All projects
              </CommandItem>
            </CommandGroup>
          </> : null}
        </CommandList>
      </Command>
    </SwitcherLoading>
  );
}

const CreateEnvironmentDialog = lazy(() => import("#/components/shell/create-environment-dialog")
  .then(({ CreateEnvironmentDialog }) => ({ default: CreateEnvironmentDialog })));

function CreateEnvironment({ scope, onOpenChange }: { scope: EnvironmentScope; onOpenChange: (open: boolean) => void }) {
  const { data: environments } = useStoreEnvironments(scope);
  const current = environments.find((row) => row.name === scope.environmentSlug);
  return <Suspense>
    <CreateEnvironmentDialog onOpenChange={onOpenChange} organizationSlug={scope.organizationSlug} projectSlug={scope.projectSlug}
      environments={environments.filter((row) => row.removal === null).map((row) => row.name)}
      from={current && current.removal === null ? current.name : null} />
  </Suspense>;
}

function EnvironmentCrumb({ scope }: { scope: EnvironmentScope }) {
  const [open, setOpen] = useState(false);
  const [creating, setCreating] = useState(false);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <CrumbTrigger label="Environment" name={scope.environmentSlug} current />
      <PopoverContent padding="none" align="start" className="w-[min(22rem,calc(100vw-2rem))]">
        <PopoverTitle className="sr-only">Switch environment</PopoverTitle>
        <SwitcherCommand scope={scope} projects={false} onPick={() => setOpen(false)} onCreate={() => { setOpen(false); setCreating(true); }} />
      </PopoverContent>
      {creating && <CreateEnvironment scope={scope} onOpenChange={setCreating} />}
    </Popover>
  );
}

/**
 * Phones: one button names the Project over the Environment and opens a sheet from the bottom that switches either, or
 * opens a pull request's preview. The page's own heading names the place.
 */
export function PhoneEnvironmentSwitcher({ scope }: { scope: EnvironmentScope }) {
  const [open, setOpen] = useState(false);
  const [creating, setCreating] = useState(false);
  return (
    <Sheet open={open} onOpenChange={setOpen}>
      <SheetTrigger render={<Button variant="ghost" aria-label={`Switch: ${scope.projectSlug}, ${scope.environmentSlug}`}
        className="h-auto min-w-0 shrink justify-start py-1 text-left" />}>
        <span className="flex min-w-0 flex-col leading-tight">
          <span className="truncate text-xs text-muted-foreground">{scope.projectSlug}</span>
          <span className="flex min-w-0 items-center gap-1 font-semibold">
            <span className="truncate">{scope.environmentSlug}</span>
          </span>
        </span>
        <ChevronsUpDownIcon data-icon="inline-end" className="text-muted-foreground" />
      </SheetTrigger>
      <SheetContent side="bottom" showCloseButton={false} className="gap-0 rounded-t-xl pb-[env(safe-area-inset-bottom)]">
        <SheetTitle className="sr-only">Switch project or environment</SheetTitle>
        <div aria-hidden="true" className="mx-auto my-2 h-1 w-10 shrink-0 rounded-full bg-border" />
        <SwitcherCommand scope={scope} projects onPick={() => setOpen(false)} onCreate={() => { setOpen(false); setCreating(true); }} />
      </SheetContent>
      {creating && <CreateEnvironment scope={scope} onOpenChange={setCreating} />}
    </Sheet>
  );
}
