import { createFileRoute, type ErrorComponentProps, lazyRouteComponent, Outlet, useLoaderData } from "@tanstack/react-router";
import { Suspense, useEffect } from "react";
import { requireUi, streamRemote } from "#/collections/route-data";
import { RouteErrorAlert } from "#/components/route-error-alert";
import { requireEnvironmentPlace } from "#/modules/live-cluster/live-cluster.route-data";
import { useLiveCluster } from "#/modules/live-cluster/live-cluster-provider";
import { stagingQueryOptions } from "#/modules/live-cluster/staging.queries";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { toErrorMessage } from "#/lib/error-message";
import { EnvironmentServices } from "#/modules/live-cluster/ui/service-controls";
import { ConnectGate } from "#/modules/live-cluster/ui/connect-gate";
import { CanvasPending } from "#/modules/live-cluster/ui/canvas-pending";

/** Apart from the page, which the router loads before it hydrates: the canvas needs the SDK's WASM. */
const LiveEnvironment = lazyRouteComponent(() => import("#/modules/live-cluster/ui/live-environment"), "LiveEnvironment");

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas",
)({
  loader: async ({ params, context, location }) => {
    void requireUi(LiveEnvironment);
    const { namespace } = await requireEnvironmentPlace(params, location);
    // The staged changes show once they land; the canvas never waits on Cloud for them.
    streamRemote(context, stagingQueryOptions(params.organizationSlug, namespace));
  },
  errorComponent: CanvasError,
  component: CanvasLayout,
});

function CanvasLayout() {
  const { organizationSlug, environmentSlug } = Route.useParams();
  const { namespace } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const connecting = useLiveCluster().state.kind === "approving";
  useEffect(() => { if (connecting) void requireUi(LiveEnvironment); }, [connecting]);
  return (
    <div className="h-full overflow-hidden">
      {/* The canvas fills the page and the top bar's crumbs name it, so its h1 is for screen readers. */}
      <h1 className="sr-only">{environmentSlug}</h1>
      <ConnectGate locked={<EnvironmentServices organizationSlug={organizationSlug} namespace={namespace} />}>
        <Suspense fallback={<CanvasPending />}>
          <LiveEnvironment namespace={namespace}>
            <Outlet />
          </LiveEnvironment>
        </Suspense>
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
