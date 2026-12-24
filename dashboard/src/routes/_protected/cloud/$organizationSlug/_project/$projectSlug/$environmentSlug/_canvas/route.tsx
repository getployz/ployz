import { createFileRoute, type ErrorComponentProps, Outlet, useLoaderData } from "@tanstack/react-router";
import { namespaceForPlace } from "@ployz/sdk/config";
import { streamRemote } from "#/collections/route-data";
import { RouteErrorAlert } from "#/components/route-error-alert";
import { stagingQueryOptions } from "#/modules/live-cluster/staging.queries";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { toErrorMessage } from "#/lib/error-message";
import { LiveEnvironment } from "#/modules/live-cluster/ui/live-environment";
import { EnvironmentServices } from "#/modules/live-cluster/ui/service-controls";
import { ConnectGate } from "#/modules/live-cluster/ui/connect-gate";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas",
)({
  loader: ({ params, context }) => {
    // The staged changes show once they land; the canvas never waits on Cloud for them.
    streamRemote(context, stagingQueryOptions(params.organizationSlug, namespaceForPlace(params.projectSlug, params.environmentSlug)));
  },
  errorComponent: CanvasError,
  component: CanvasLayout,
});

function CanvasLayout() {
  const { organizationSlug, environmentSlug } = Route.useParams();
  const { namespace } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  return (
    <div className="h-full overflow-hidden">
      {/* The canvas fills the page and the top bar's crumbs name it, so its h1 is for screen readers. */}
      <h1 className="sr-only">{environmentSlug}</h1>
      <ConnectGate locked={<EnvironmentServices organizationSlug={organizationSlug} namespace={namespace} />}>
        <LiveEnvironment namespace={namespace}>
          <Outlet />
        </LiveEnvironment>
      </ConnectGate>
    </div>
  );
}

function CanvasError({ error }: ErrorComponentProps) {
  return (
    <div className="flex h-full items-center justify-center p-6">
      <RouteErrorAlert title="Couldn’t load this environment" description={toErrorMessage(error, "Your servers couldn't be read.")} />
    </div>
  );
}
