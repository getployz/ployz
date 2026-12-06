import { createFileRoute, redirect } from "@tanstack/react-router";
import { Effect, Option, Schema } from "effect";
import { prefetchRemoteWithStoreViews } from "#/modules/config-store/store.route-data";
import { DashboardPage } from "#/components/dashboard-page";
import { environmentsQuery, servicesQuery } from "#/modules/config-store/store-view.queries";
import { missingStorePrGrantsQueryOptions } from "#/modules/config-store/store-pr-grants.queries";
import { prPlansQuery } from "#/modules/config-store/store-pull-requests";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { organizationAsksQueryOptions } from "#/modules/policy/asks.queries";
import { prefetchPreviews, requirePreviewRepository, streamPreviewRule } from "#/modules/previews/previews.route-data";
import { StoreProjectSettings } from "../-components/store-settings";
import { StoreRenameLock } from "../-components/StoreRenameLock";
import { ProjectEnvironments } from "../-components/project-environments";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/settings/",
)({
  staticData: { section: "settings" },
  validateSearch: Schema.toStandardSchemaV1(Schema.Struct({
    scope: Schema.optional(Schema.Literals(["environment", "project"]).pipe(Schema.catchDecoding(() => Effect.succeed(Option.none())))),
    environment: Schema.optional(Schema.String),
    previews: Schema.optional(Schema.Number.pipe(Schema.catchDecoding(() => Effect.succeed(Option.none())))),
    edit: Schema.optional(Schema.Boolean),
  })),
  beforeLoad: ({ params, search: { scope, ...search } }) => {
    if (scope === undefined) return;
    throw redirect({ to: ".", params, search: scope === "environment" ? { ...search, environment: params.environmentSlug } : search, replace: true });
  },
  loaderDeps: ({ search }) => ({ previews: search.previews }),
  loader: async ({ params, context, deps }) => {
    await prefetchRemoteWithStoreViews(context, params.organizationSlug,
      [servicesQuery({ project: params.projectSlug, environment: params.environmentSlug }), environmentsQuery(params.projectSlug), prPlansQuery(params.projectSlug)],
      missingStorePrGrantsQueryOptions(params.organizationSlug, params.projectSlug),
      organizationMembersQueryOptions(params.organizationSlug),
      organizationAsksQueryOptions(params.organizationSlug));
    if (deps.previews === undefined) return;
    const repository = await requirePreviewRepository(context, params, String(deps.previews));
    streamPreviewRule(context, params.organizationSlug, { project: params.projectSlug, repository: repository.repository, start_from: repository.startFrom ?? params.environmentSlug });
    await prefetchPreviews(context, params.organizationSlug, { project: params.projectSlug, repository: repository.repository, number: null });
  },
  component: RouteComponent,
});

function RouteComponent() {
  const params = Route.useParams();
  return (
    <DashboardPage width="content" title="Settings">
      <StoreRenameLock>
        <StoreProjectSettings {...params}>
          <ProjectEnvironments place={params} />
        </StoreProjectSettings>
      </StoreRenameLock>
    </DashboardPage>
  );
}
