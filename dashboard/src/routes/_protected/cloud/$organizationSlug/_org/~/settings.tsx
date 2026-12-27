import { Suspense } from "react";
import { useQuery } from "@tanstack/react-query";
import { createFileRoute, redirect, useNavigate } from "@tanstack/react-router";
import { Effect, Option, Schema } from "effect";
import { prefetchRemote, streamRemote } from "#/collections/route-data";
import { DashboardPage } from "#/components/dashboard-page";
import { Skeleton } from "#/components/ui/skeleton";
import { ORGANIZATION_SETTINGS_SECTIONS, type OrganizationSettingsSection } from "#/components/shell/dashboard-navigation-model";
import { CONNECT_NOTICES, OFFER_MAX_LENGTH } from "#/modules/github/github-connect";
import { githubOfferQueryOptions, organizationGithubQueryOptions } from "#/modules/github/github-connect.queries";
import { GithubSettings } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/github-settings";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { organizationTokensQueryOptions } from "#/modules/identity/organization-token.queries";
import { TokensSettings } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/tokens-settings";
import { organizationStateQueryOptions } from "#/modules/organization/organization-state.queries";
import { MembersSettings } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/members-settings";
import { SupportAccessSection } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/support-access-section";
import { OrganizationNameSection } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/organization-name-section";
import { EnrollmentSection } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/enrollment-section";
import { OrganizationDanger } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/organization-danger";
import { BackupsSettings } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/backups-settings";
import { RegistryLoginsSettings } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/registry-logins-settings";
import { registryLoginsQuery } from "#/modules/registry-logins/registry-logins.queries";
import { TrashSettings } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/trash-settings";
import { organizationTrash } from "#/modules/trash/trash.queries";
import { AgentsSettings } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/agents-settings";
import { visitorKey } from "#/modules/drafts/drafts.queries";

const settingsSectionSchema = Schema.Literals(ORGANIZATION_SETTINGS_SECTIONS.map(({ id }) => id));

const MOVED_SECTIONS = {
  network: "/cloud/$organizationSlug/~/servers/public-networking",
  builds: "/cloud/$organizationSlug/~/servers/builds",
} as const;

// Not `tab`: search keys share one type across routes, and the service panel's `tab` means something else.
const settingsSearchSchema = Schema.Struct({
  section: Schema.optional(Schema.Union([settingsSectionSchema, Schema.Literals(["network", "builds"])]).pipe(
    Schema.catchDecoding(() => Effect.succeed(Option.some("general" as const))),
  )),
  connect: Schema.optional(Schema.Literals(CONNECT_NOTICES).pipe(Schema.catchDecoding(() => Effect.succeedNone))),
  offer: Schema.optional(Schema.String.check(Schema.isMaxLength(OFFER_MAX_LENGTH)).pipe(Schema.catchDecoding(() => Effect.succeedNone))),
});

// Keep the route loader independent of these components so the router can split them out of startup.
const SECTION_PAGES = {
  general: GeneralSection,
  members: MembersSettings,
  tokens: TokensSettings,
  github: GithubSettings,
  backups: BackupsSettings,
  "registry-logins": RegistryLoginsSettings,
  trash: TrashSettings,
  agents: AgentsSettings,
};

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_org/~/settings",
)({
  staticData: { section: "organization-settings" },
  validateSearch: Schema.toStandardSchemaV1(settingsSearchSchema),
  beforeLoad: ({ params, search }) => {
    if (search.section === "network" || search.section === "builds") {
      throw redirect({ to: MOVED_SECTIONS[search.section], params: { organizationSlug: params.organizationSlug }, replace: true });
    }
  },
  loaderDeps: ({ search }) => ({ section: settingsSection(search.section), offer: search.offer }),
  loader: ({ params: { organizationSlug }, context, deps: { section, offer } }) => {
    if (section === "trash") streamRemote(context, organizationTrash(organizationSlug));
    if (section === "registry-logins") streamRemote(context, registryLoginsQuery(organizationSlug));
    return prefetchRemote(context,
      organizationMembersQueryOptions(organizationSlug),
      ...section === "tokens" ? [organizationTokensQueryOptions(organizationSlug)] : [],
      ...section === "agents" ? [visitorKey(organizationSlug)] : [],
      ...section === "github" ? [organizationGithubQueryOptions(organizationSlug)] : [],
      ...section === "github" && offer ? [githubOfferQueryOptions(organizationSlug, offer)] : [],
    );
  },
  component: RouteComponent,
});

function RouteComponent() {
  const { organizationSlug } = Route.useParams();
  const search = Route.useSearch();
  const { connect, offer } = search;
  const section = settingsSection(search.section);
  const navigate = useNavigate({ from: Route.fullPath });
  const Section = SECTION_PAGES[section];

  return (
    <DashboardPage width="content" title="Organization">
      {/* The rail, or on phones the strip under the top bar, picks the section. */}
      <Suspense fallback={<SettingsSectionPending />}>
        <Section
          organizationSlug={organizationSlug}
          notice={connect}
          offer={offer}
          clearConnectSearch={() => void navigate({ search: { section }, replace: true })}
        />
      </Suspense>
    </DashboardPage>
  );
}

function SettingsSectionPending() {
  return (
    <div aria-hidden className="flex flex-col gap-6">
      {[0, 1].map((section) => (
        <div key={section} className="flex flex-col gap-3 rounded-xl border p-4">
          <Skeleton className="h-5 w-40" />
          <Skeleton className="h-10 w-full" />
          <Skeleton className="h-10 w-full" />
        </div>
      ))}
    </div>
  );
}

const settingsSection = (section: typeof settingsSearchSchema.Type["section"]): OrganizationSettingsSection =>
  section === undefined || section === "network" || section === "builds" ? "general" : section;

function GeneralSection({ organizationSlug }: { organizationSlug: string }) {
  const supportAvailable = useQuery(organizationStateQueryOptions(organizationSlug)).data?.supportAvailable === true;
  return (
    <div className="flex flex-col gap-6">
      <OrganizationNameSection organizationSlug={organizationSlug} />
      <EnrollmentSection organizationSlug={organizationSlug} />
      {supportAvailable ? <SupportAccessSection organizationSlug={organizationSlug} /> : null}
      <OrganizationDanger organizationSlug={organizationSlug} />
    </div>
  );
}
