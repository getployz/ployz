import { DEFAULT_REGION } from "#/modules/machines/server-regions";
import { effectiveVolumes } from "#/modules/config-store/store-volumes";
import { replicaCount } from "#/modules/config-store/volume-sharing";
import { CANVAS_FIT_VIEW } from "./canvas/constants";
import { Suspense, useMemo, useRef, useState } from "react";
import {
  Background,
  BackgroundVariant,
  ReactFlow,
  ReactFlowProvider,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { eq, useLiveSuspenseQuery } from "@tanstack/react-db";
import { useStructurallyShared } from "#/lib/structural-sharing";
import { Outlet, useLoaderData, useParams } from "@tanstack/react-router";
import { getCanvasGroupsCollection, getCanvasPositionsCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { parseLiveQueryRow } from "#/lib/tanstack-db";
import { canvasGroupSchema } from "#/modules/canvas/canvas-groups";
import { canvasPositionSchema } from "#/modules/canvas/canvas-positions";
import { CanvasInspectorOverlay } from "./CanvasInspectorOverlay";
import { useCanvasInspectorSelection } from "./useCanvasInspectorSelection";
import { LOADING_NODE, canvasNodeTypes } from "./canvas/canvas-node-types";
import { useStorePendingNodes } from "#/modules/config-store/store-pending";
import { BottomBarSlot, OpenReview } from "./canvas/BottomBar";
import { CanvasFlow } from "./canvas/CanvasFlow";
import { buildScopedServiceEdges } from "./canvas/group-layout";
import { arrivingNodes, buildStoreNodes, canvasPlacements, volumeTrays } from "./canvas/nodes";
import type { StoreCanvas } from "./canvas/types";
import type { EnvironmentRef } from "@ployz/sdk";
import { configTrays } from "#/modules/config-store/store-configs";
import { configsQuery, diffQuery, environmentSettingsQuery, namespaceQuery, requireView, servicesQuery, useStoreViews, volumesQuery } from "#/modules/config-store/store-view.queries";
import { desiredReplicas } from "#/modules/config-store/replica-rows";
import { serviceChangeCount, serviceChanges, serviceSettingRows, settingText } from "#/modules/config-store/store-services";
import { notSetVariables } from "#/modules/config-store/store-variables";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { RuntimeLensProvider } from "./canvas/RuntimeLensProvider";
import { StoreRenameLock } from "./StoreRenameLock";

export function PendingCanvas() {
  return (
    <div className="canvas-graph">
    <ReactFlowProvider
      initialNodes={[LOADING_NODE]}
      initialWidth={1200}
      initialHeight={800}
      fitView
      initialMaxZoom={1.25}
    >
      <ReactFlow
        nodes={[LOADING_NODE]}
        edges={[]}
        nodeTypes={canvasNodeTypes}
        width={1200}
        height={800}
        fitView
        proOptions={{ hideAttribution: true }}
        nodesDraggable={false}
        nodesConnectable={false}
        panOnDrag={false}
        zoomOnScroll={false}
      >
        <Background variant={BackgroundVariant.Dots} gap={16} size={1} />
      </ReactFlow>
    </ReactFlowProvider>
    </div>
  );
}

const storeViewQueries = (ref: EnvironmentRef) =>
  [servicesQuery(ref), environmentSettingsQuery(ref), diffQuery(ref), volumesQuery(ref), namespaceQuery(ref), configsQuery(ref)] as const;
type StoreViewResults = ReturnType<typeof useStoreViews<ReturnType<typeof storeViewQueries>>>;

function canvasStore(
  [servicesResult, settingsResult, diffResult, volumesResult, namespace, configsResult]: StoreViewResults,
  pending: ReturnType<typeof useStorePendingNodes>,
): StoreCanvas | null {
  // A deleted Environment goes from under the open page; the canvas just stops drawing.
  if ([servicesResult, settingsResult, diffResult, volumesResult, configsResult].some((r) => !r.ok && r.refusal.code === "not_found")) {
    return null;
  }
  const services = requireView(servicesResult);
  const settings = requireView(settingsResult);
  const diff = requireView(diffResult);
  const volumes = { ...requireView(volumesResult), volumes: effectiveVolumes(requireView(volumesResult).volumes, services.services, settings) };
  const configListings = requireView(configsResult).configs;
  const configs = configTrays(services.services, configListings, diff);
  const { trays, unmounted } = volumeTrays(services.services, volumes.volumes, diff,
    (name) => replicaCount(serviceSettingRows(settings, name).get("replicas")));
  return {
    services: services.services.map((service) => {
      const changes = serviceChanges(diff, service.id);
      // What runs asks for the deployed count, not one the next Deploy would set.
      const row = serviceSettingRows(settings, service.name).get("replicas");
      const replicas = changes.get("replicas")?.before ?? row?.value;
      // Its containers are named by the deployed private DNS until the Deploy that changes it lands.
      const privateDns = settingText(changes.get("privateDns")?.before) || service.private_dns;
      return {
        service,
        changeCount: serviceChangeCount(diff, service.id),
        runtimeIdentity: namespace.ok ? `${namespace.value.namespace}/${privateDns}` : null,
        desiredReplicas: desiredReplicas(replicas),
        replicas: row?.value ?? row?.default ?? 1,
        trays: trays.get(service.id) ?? [],
        configTrays: configs.trays.get(service.id) ?? [],
        notSet: notSetVariables(serviceSettingRows(settings, service.name), changes),
      };
    }),
    volumes: volumes.volumes,
    configs: configListings,
    unmountedVolumes: unmounted,
    unmountedConfigs: configs.unmounted,
    diff,
    region: settings.region ?? DEFAULT_REGION,
    arriving: arrivingNodes(pending.arriving, [...services.services, ...volumes.volumes, ...configListings]),
  };
}

/** The canvas over the Config Store: its Services, Volumes and Configs, where the canvas last put them. */
function CanvasWithData() {
  const scope = useCollectionScope();
  const { organizationSlug, projectSlug, environmentSlug } = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const { store: ref, environmentId } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const { organizationId } = useLoaderData({ from: "/_protected/cloud/$organizationSlug" });
  const views = useStoreViews(organizationSlug, storeViewQueries(ref));
  const { selectedNodeId } = useCanvasInspectorSelection();
  const positions = getCanvasPositionsCollection(organizationSlug, scope);
  const { data: positionRows } = useLiveSuspenseQuery({
    queryKey: ["canvas-positions", positions.id, environmentId],
    query: (q) => q.from({ position: positions }).where(({ position }) => eq(position.environmentId, environmentId))
      .select(({ position }) => position),
  });
  const groupsCollection = getCanvasGroupsCollection(organizationSlug, scope);
  const { data: groupRows } = useLiveSuspenseQuery({
    queryKey: ["canvas-groups", groupsCollection.id, environmentId],
    query: (q) => q.from({ group: groupsCollection }).where(({ group }) => eq(group.environmentId, environmentId))
      .select(({ group }) => group),
  });
  const pending = useStorePendingNodes(organizationSlug, ref);
  const canvasPositions = useMemo(() => positionRows.map((row) => parseLiveQueryRow(canvasPositionSchema, row)), [positionRows]);
  const canvasGroups = useMemo(() => groupRows.map((row) => parseLiveQueryRow(canvasGroupSchema, row)), [groupRows]);
  const store = useStructurallyShared(canvasStore(views, pending));
  const placements = useMemo(() => store === null ? null : canvasPlacements(store, canvasPositions), [store, canvasPositions]);
  if (store === null || placements === null) return <PendingCanvas />;
  const initialNodes = buildStoreNodes(store, canvasPositions, environmentId, { groups: canvasGroups });
  const initialEdges = buildScopedServiceEdges(store.services, canvasGroups, canvasPositions, null);

  return (
    <ReactFlowProvider
      key={`${projectSlug}/${environmentSlug}`}
      initialNodes={initialNodes}
      initialEdges={initialEdges}
      initialWidth={1200}
      initialHeight={800}
      // A link to a node that isn't here (stale, deleted) shows the whole canvas, not an unfitted corner.
      fitView={!initialNodes.some((node) => node.id === selectedNodeId)}
      initialFitViewOptions={CANVAS_FIT_VIEW}
      initialMaxZoom={1.25}
    >
      <CanvasFlow
        organizationId={organizationId}
        environmentId={environmentId}
        canvasPositions={canvasPositions}
        canvasGroups={canvasGroups}
        placements={placements}
        store={store}
      />
    </ReactFlowProvider>
  );
}

export function EnvironmentCanvasScene() {
  const { organizationSlug, projectSlug, environmentSlug } = useParams({
    from: ENVIRONMENT_ROUTE_FROM,
  });
  const canvasKey = `${organizationSlug}/${projectSlug}/${environmentSlug}`;
  const { selectedNodeId, selectedServiceId } = useCanvasInspectorSelection();
  const [bottomBarSlot, setBottomBarSlot] = useState<HTMLElement | null>(null);
  const openReview = useRef<(() => void) | null>(null);

  return (
    <OpenReview.Provider value={openReview}>
    <BottomBarSlot.Provider value={bottomBarSlot}>
    <CanvasInspectorOverlay
      selection={selectedNodeId ? {
        key: `${canvasKey}/${selectedServiceId ? "service" : "resource"}/${selectedNodeId}`,
        nodeId: selectedNodeId,
      } : null}
      canvas={<>
        <Suspense fallback={<PendingCanvas />}>
          <RuntimeLensProvider organizationSlug={organizationSlug}>
            <CanvasWithData key={canvasKey} />
          </RuntimeLensProvider>
        </Suspense>
        <div ref={setBottomBarSlot} className="contents" />
      </>}
    >
      <StoreRenameLock className="h-full"><Outlet /></StoreRenameLock>
    </CanvasInspectorOverlay>
    </BottomBarSlot.Provider>
    </OpenReview.Provider>
  );
}
