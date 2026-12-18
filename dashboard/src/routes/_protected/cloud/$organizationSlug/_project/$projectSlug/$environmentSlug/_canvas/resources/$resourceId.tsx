import { lazy, Suspense } from "react";
import { createFileRoute, useLoaderData } from "@tanstack/react-router";
import { Schema } from "effect";
import { prefetchStoreResource } from "#/modules/config-store/store.route-data";
import { canvasQuery, requireView, useStoreView } from "#/modules/config-store/store-view.queries";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { parseMirrorResourceId } from "#/modules/volume-placement/volume-placement";
import { volumePlacementsQueryOptions } from "#/modules/volume-placement/volume-placement.queries";
import {
  CanvasInspectorError,
  CanvasInspectorPending,
} from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorRouteStates";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { StoreVolumeDrawer } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/resources/$resourceId/-components/StoreVolumeDrawer";
import { volumeSearchSchema } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/resources/$resourceId/-components/volume-pages";

const StoreConfigDrawer = lazy(() => import("./$resourceId/-components/StoreConfigDrawer").then(({ StoreConfigDrawer }) => ({ default: StoreConfigDrawer })));

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/resources/$resourceId",
)({
  validateSearch: Schema.toStandardSchemaV1(volumeSearchSchema),
  loader: ({ params, context }) => prefetchStoreResource(
    context,
    params.organizationSlug,
    { project: params.projectSlug, environment: params.environmentSlug },
    params.resourceId,
    volumePlacementsQueryOptions(params.organizationSlug),
    organizationMembersQueryOptions(params.organizationSlug),
  ),
  remountDeps: ({ params }) => ({
    organizationSlug: params.organizationSlug,
    projectSlug: params.projectSlug,
    environmentSlug: params.environmentSlug,
  }),
  pendingComponent: CanvasInspectorPending,
  errorComponent: () => <CanvasInspectorError noun="Resource" />,
  component: RouteComponent,
});

function RouteComponent() {
  const params = Route.useParams();
  const { store } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const canvas = useStoreView(params.organizationSlug, canvasQuery(store));
  const config = requireView(canvas).configs.configs.find((candidate) => candidate.id === params.resourceId);
  if (config) return (
    <Suspense fallback={<CanvasInspectorPending />}>
      <StoreConfigDrawer params={params} config={config} />
    </Suspense>
  );
  const mirror = parseMirrorResourceId(params.resourceId);
  return mirror ? <StoreVolumeDrawer params={params} volumeId={mirror.volumeId} copy={mirror.server} /> : <StoreVolumeDrawer params={params} />;
}
