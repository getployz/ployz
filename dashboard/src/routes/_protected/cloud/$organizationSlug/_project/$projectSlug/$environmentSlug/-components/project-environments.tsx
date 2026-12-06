import { Suspense, useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { getRouteApi, Link } from "@tanstack/react-router";
import type { AskOrAllow, EnvironmentAsks, EnvironmentListing, PrPlan } from "@ployz/sdk";
import { ChevronRightIcon, GitPullRequestIcon, LayersIcon } from "lucide-react";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { SettingsList } from "#/components/settings/settings-list";
import { CARD_CHILD, SettingsSection, SettingsText } from "#/components/settings/settings-section";
import { Badge } from "#/components/ui/badge";
import { Item, ItemActions, ItemMedia } from "#/components/ui/item";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "#/components/ui/sheet";
import { Skeleton } from "#/components/ui/skeleton";
import type { EnvironmentRouteParams } from "#/lib/environment-routes";
import { prPlansQuery } from "#/modules/config-store/store-pull-requests";
import { environmentsQuery, useStoreView } from "#/modules/config-store/store-view.queries";
import { organizationAsksQueryOptions } from "#/modules/policy/asks.queries";
import type { OrganizationAsks } from "#/modules/policy/decide";
import { previewsQueryOptions } from "#/modules/previews/previews.queries";
import { PreviewSettingsActions, RepositoryPreviewSettings } from "./previews/PreviewSettingsPage";
import { StoreEnvironmentSettings } from "./store-settings";
import { StoreRenameLock } from "./StoreRenameLock";

const settingsRoute = getRouteApi("/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/settings/");
const SETTINGS_FROM = "/cloud/$organizationSlug/$projectSlug/$environmentSlug/settings/";

/**
 * The Project's Environments, one row each, then Pull requests: the copy each preview starts as. A row opens its
 * settings in a sheet, named in the URL by `?environment=` or `?previews=`.
 */
export function ProjectEnvironments({ place }: { place: EnvironmentRouteParams }) {
  const { environment: openEnvironment, previews: openRepository, edit } = settingsRoute.useSearch();
  const navigate = settingsRoute.useNavigate();
  const listing = useStoreView(place.organizationSlug, environmentsQuery(place.projectSlug));
  const plansRead = useStoreView(place.organizationSlug, prPlansQuery(place.projectSlug));
  const { data: organizationAsks } = useQuery(organizationAsksQueryOptions(place.organizationSlug));
  if (!listing.ok) return null;
  const environments = listing.value.environments.filter((row) => row.pull_request === undefined && row.removal === null)
    .sort((a, b) => Number(b.default) - Number(a.default));
  const plans = plansRead.ok ? plansRead.value.plans : [];
  const close = () => void navigate({ to: ".", search: {} });
  const defaultEnvironment = environments.find((row) => row.default)?.name;
  const openPlan = plans.find((plan) => plan.repository_id === openRepository);

  return (
    <>
      <SettingsSection id="environments" title="Environments">
        <SettingsList label="Environments">
          {environments.map((environment) => (
            <EnvironmentRow key={environment.id} environment={environment} organizationAsks={organizationAsks} />
          ))}
          <PullRequestsRow place={place} plans={plans} />
        </SettingsList>
      </SettingsSection>
      <SettingsSheet open={openEnvironment !== undefined && environments.some((row) => row.name === openEnvironment)} onClose={close}
        title={openEnvironment} description="Environment settings">
        {(name) => (
          <StoreEnvironmentSettings organizationSlug={place.organizationSlug} projectSlug={place.projectSlug} environmentSlug={name}
            onDeleted={() => void (name === place.environmentSlug && defaultEnvironment !== undefined
              ? navigate({ to: ".", params: { ...place, environmentSlug: defaultEnvironment }, search: {}, replace: true })
              : close())} />
        )}
      </SettingsSheet>
      <SettingsSheet open={openPlan !== undefined} onClose={close} title={openPlan?.repository} description="Preview settings">
        {(repository) => {
          const plan = plans.find((candidate) => candidate.repository === repository);
          if (plan === undefined) return null;
          const params = { ...place, repositoryId: String(plan.repository_id) };
          return (
            <>
              <PreviewSettingsActions params={params} repository={plan.repository} />
              <RepositoryPreviewSettings key={plan.repository_id} params={params} repository={plan.repository}
                repositoryId={plan.repository_id} edit={edit === true} />
            </>
          );
        }}
      </SettingsSheet>
    </>
  );
}

function SheetRow({ media, label, hint, search }: {
  media: ReactNode;
  label: ReactNode;
  hint: ReactNode;
  search: { environment: string } | { previews: number } | null;
}) {
  return (
    <Item role="listitem" className={CARD_CHILD} render={search === null ? undefined : <Link from={SETTINGS_FROM} to="." search={search} />}>
      <ItemMedia variant="icon">{media}</ItemMedia>
      <SettingsText label={label} hint={hint} />
      {search === null ? null : <ItemActions><ChevronRightIcon className="text-muted-foreground" /></ItemActions>}
    </Item>
  );
}

function EnvironmentRow({ environment, organizationAsks }: { environment: EnvironmentListing; organizationAsks: OrganizationAsks | undefined }) {
  const approvals = approvalsLine(environment.asks, organizationAsks);
  return (
    <SheetRow media={<LayersIcon />} search={{ environment: environment.name }}
      label={<>{environment.name}{environment.default ? <Badge variant="secondary">Default</Badge> : null}</>}
      hint={[environment.copied_from === null ? null : `Copied from ${environment.copied_from}`, approvals].filter(Boolean).join(" · ") || undefined} />
  );
}

function approvalsLine(asks: EnvironmentAsks, organization: OrganizationAsks | undefined) {
  const agent: AskOrAllow | undefined = asks.agent_deploys ?? organization?.agentDeploys;
  const destructive: AskOrAllow | undefined = asks.destructive_deploys ?? organization?.destructiveDeploys;
  if (agent === undefined || destructive === undefined) return null;
  if (agent === "ask") return destructive === "ask" ? "Agents ask before deploying" : "Agents ask before deploying, except destructive deploys";
  return destructive === "ask" ? "Agents ask before destructive deploys" : "Agents deploy without asking";
}

function PullRequestsRow({ place, plans }: { place: EnvironmentRouteParams; plans: readonly PrPlan[] }) {
  const first = plans.find((plan) => plan.start_from === place.environmentSlug) ?? plans[0];
  return (
    <SheetRow media={<GitPullRequestIcon />} search={first === undefined ? null : { previews: first.repository_id }}
      label="Pull requests"
      hint={plans.length === 0 ? "No service deploys from GitHub yet."
        : <span className="flex flex-col">{plans.map((plan) => <PreviewsLine key={plan.repository_id} place={place} plan={plan} named={plans.length > 1} />)}</span>} />
  );
}

function PreviewsLine({ place, plan, named }: { place: EnvironmentRouteParams; plan: PrPlan; named: boolean }) {
  const { data } = useQuery(previewsQueryOptions(place.organizationSlug, useCollectionScope(),
    { project: place.projectSlug, repository: plan.repository, number: null }));
  const settings = data?.ok ? data.value.settings : undefined;
  const state = settings === undefined ? null : settings === null ? "Previews off" : `Previews on, each a copy of ${settings.start_from}`;
  return <span>{named ? `${plan.repository}: ` : ""}{state ?? "…"}</span>;
}

function SettingsSheet({ open, title, description, onClose, children }: {
  open: boolean;
  title: string | undefined;
  description: string;
  onClose: () => void;
  children: (title: string) => ReactNode;
}) {
  const [titleWhileClosing, setTitleWhileClosing] = useState(open ? title : undefined);
  if (open && title !== undefined && title !== titleWhileClosing) setTitleWhileClosing(title);
  return (
    <Sheet open={open} onOpenChange={(next) => { if (!next) onClose(); }}>
      <SheetContent className="gap-0 data-[side=right]:sm:max-w-xl">
        <SheetHeader>
          <SheetTitle>{titleWhileClosing}</SheetTitle>
          <SheetDescription>{description}</SheetDescription>
        </SheetHeader>
        <StoreRenameLock className="flex min-h-0 flex-1 flex-col gap-6 overflow-y-auto px-4 pb-4">
          <Suspense fallback={<SheetPending />}>{titleWhileClosing === undefined ? null : children(titleWhileClosing)}</Suspense>
        </StoreRenameLock>
      </SheetContent>
    </Sheet>
  );
}

function SheetPending() {
  return (
    <div role="status" aria-label="Loading" className="flex flex-col gap-3">
      {Array.from({ length: 4 }, (_, index) => <Skeleton key={index} className="h-12 w-full" />)}
    </div>
  );
}
