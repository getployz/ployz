import { Suspense } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { Schema } from "effect";
import { StoreDeploymentPage } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/StoreDeploymentPage";
import { DeploymentsPageError, DeploymentsPagePending } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/deployments/DeploymentsPageStates";
import { runSearchSchema } from "#/modules/config-store/deployments/run-search";

/** One Deployment's Run. `job` picks the build or node its panel shows, `origin` is the Architecture node its back returns to. */
export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/deployments/$deploymentId")({
  staticData: { section: "deployments" },
  validateSearch: Schema.toStandardSchemaV1(runSearchSchema),
  pendingComponent: DeploymentsPagePending,
  errorComponent: () => <DeploymentsPageError noun="Run" />,
  component: RouteComponent,
});

function RouteComponent() {
  return (
    <div className="@container flex h-full min-h-0 flex-col">
      <Suspense fallback={<DeploymentsPagePending title="Deployment" />}>
        <StoreDeploymentPage deploymentId={Route.useParams().deploymentId} search={Route.useSearch()} />
      </Suspense>
    </div>
  );
}
