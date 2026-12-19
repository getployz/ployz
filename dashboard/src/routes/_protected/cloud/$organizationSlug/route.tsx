import { useEffect } from "react";
import { TypedSecretsDialog } from "#/modules/sealing/typed-secrets-dialog";
import { KeyHoldersBanner } from "#/modules/sealing/key-holders-banner";
import { createFileRoute, Outlet, retainSearchParams, useMatches, useNavigate, useParams } from "@tanstack/react-router";
import { Schema } from "effect";
import { useOrganizationChanges } from "#/collections/org-changes.stream";
import { requireOrganizationWithOrgStore } from "#/modules/organization/organization.route-data";
import { carriedIntent, IntentSearch } from "#/modules/onboarding/intent";
import { DashboardShell } from "#/components/shell/dashboard-shell";
import { LiveClusterProvider } from "#/modules/live-cluster/live-cluster-provider";
import type { DashboardScope } from "#/components/shell/dashboard-navigation-model";
import { rememberSelectedOrganization, useOrganizationName } from "#/modules/organization/organization-state.queries";
import { RuntimeProvider } from "#/providers/runtime-provider";
import { setPostHogOrganization } from "#/modules/analytics/posthog";

/**
 * `chat` names the open agent thread; it rides along every Organization page so the sidebar stays put.
 * `inbox=needs-you` opens the Inbox, the page an agent's approval link sends a person to.
 */
const OrganizationSearch = Schema.Struct({
  chat: Schema.optional(Schema.String),
  inbox: Schema.optional(Schema.String),
  ...IntentSearch.fields,
});

export const Route = createFileRoute("/_protected/cloud/$organizationSlug")({
  validateSearch: Schema.toStandardSchemaV1(OrganizationSearch),
  search: { middlewares: [retainSearchParams(["chat"])] },
  loaderDeps: ({ search }) => ({ intent: carriedIntent(search) }),
  loader: async ({ params, context, location, deps }) => {
    const organization = await requireOrganizationWithOrgStore(context, params.organizationSlug, location.pathname, deps.intent);
    return { organizationId: organization.id, access: organization.access, onboarding: organization.onboarding };
  },
  component: RouteComponent,
});

function RouteComponent() {
  const params = Route.useParams();
  const { queryClient, session } = Route.useRouteContext();
  const { organizationId, access } = Route.useLoaderData();
  const organizationName = useOrganizationName(params.organizationSlug);
  useOrganizationChanges(params.organizationSlug, organizationId);
  useEffect(() => {
    // A support visit isn't the customer's usage.
    if (access === "member") setPostHogOrganization(organizationId, { name: organizationName, slug: params.organizationSlug });
  }, [access, organizationId, organizationName, params.organizationSlug]);
  useEffect(() => {
    void rememberSelectedOrganization(queryClient, params.organizationSlug, session.session.activeOrganizationSlug);
  }, [queryClient, params.organizationSlug, session.session.activeOrganizationSlug]);

  return (
    <RuntimeProvider organizationSlug={params.organizationSlug}>
      <LiveClusterProvider organizationSlug={params.organizationSlug}>
        <OrganizationLayout />
      </LiveClusterProvider>
    </RuntimeProvider>
  );
}

/** One shell for every organization page, so navigation never remounts or hides it. */
function OrganizationLayout() {
  const { organizationSlug } = Route.useParams();
  const { projectSlug, environmentSlug } = useParams({ strict: false });
  const { chat } = Route.useSearch();
  const { access, onboarding } = Route.useLoaderData();
  const organizationName = useOrganizationName(organizationSlug);
  const navigate = useNavigate();
  const bare = useMatches({ select: (matches) => matches.some((match) => match.staticData.bare === true) }) || onboarding;
  const scope: DashboardScope = projectSlug && environmentSlug
    ? { kind: "environment", organizationSlug, projectSlug, environmentSlug }
    : { kind: "all", organizationSlug };
  return (
    <DashboardShell scope={scope} chat={chat} bare={bare}
      banner={access === "support" ? (
        <div className="shrink-0 border-b bg-muted px-4 py-1.5 text-sm text-muted-foreground">Viewing {organizationName} as Ployz support.</div>
      ) : <KeyHoldersBanner organizationSlug={organizationSlug} />}
      onChat={(thread) => void navigate({ to: ".", search: (prev) => ({ ...prev, chat: thread }), replace: true })}>
      <Outlet />
      <TypedSecretsDialog />
    </DashboardShell>
  );
}
