import { createFileRoute } from "@tanstack/react-router";
import { Effect, Option, Schema } from "effect";
import { prefetchStoreViews } from "#/modules/config-store/store.route-data";
import { diffQuery, historyQuery } from "#/modules/config-store/store-view.queries";
import { EnvironmentHistory } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/EnvironmentHistory";
import { DeploymentsPageError, DeploymentsPagePending } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/deployments/DeploymentsPageStates";

/** The Environment's Saved versions. `revision` picks one out. */
export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/deployments/versions")({
  staticData: { section: "deployments" },
  validateSearch: Schema.toStandardSchemaV1(Schema.Struct({
    revision: Schema.optional(Schema.Number.pipe(Schema.catchDecoding(() => Effect.succeed(Option.none())))),
  })),
  // Prefetch diff and default history page together in one batched round trip.
  loader: ({ params, context }) => {
    const store = { project: params.projectSlug, environment: params.environmentSlug };
    return prefetchStoreViews(context, params.organizationSlug, diffQuery(store), historyQuery(store, null));
  },
  pendingComponent: DeploymentsPagePending,
  errorComponent: () => <DeploymentsPageError noun="Versions" />,
  component: RouteComponent,
});

function RouteComponent() {
  return <EnvironmentHistory revision={Route.useSearch().revision} />;
}
