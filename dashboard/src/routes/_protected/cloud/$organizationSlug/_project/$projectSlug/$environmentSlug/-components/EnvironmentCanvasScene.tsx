import { DEFAULT_REGION } from "#/modules/machines/server-regions";
import { effectiveVolumes } from "#/modules/config-store/store-volumes";
import { replicaCount } from "#/modules/config-store/volume-sharing";
import { CANVAS_FIT_VIEW, CANVAS_MIN_ZOOM } from "./canvas/constants";
import { Suspense, memo, useMemo, useRef, useState } from "react";
import type { SettingRow } from "@ployz/sdk";
import {
  Background,
  BackgroundVariant,
  ReactFlow,
  ReactFlowProvider,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { eq, useLiveSuspenseQuery } from "@tanstack/react-db";
import { useStructurallyShared } from "#/lib/structural-sharing";
import { Outlet, useHydrated, useLoaderData, useParams, useRouter } from "@tanstack/react-router";
import { getCanvasGroupsCollection, getCanvasPositionsCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { parseLiveQueryRow } from "#/lib/tanstack-db";
import { canvasGroupSchema, type CanvasGroup } from "#/modules/canvas/canvas-groups";
import { canvasPositionSchema, type CanvasPlacement, type CanvasPosition } from "#/modules/canvas/canvas-positions";
import { CanvasInspectorOverlay } from "./CanvasInspectorOverlay";
import { selectedNodeIdFromMatches } from "./useCanvasInspectorSelection";
import { LOADING_NODE, canvasNodeTypes } from "./canvas/canvas-node-types";
import { useStorePendingNodes } from "#/modules/config-store/store-pending";
import { BottomBarSlot, OpenReview } from "./canvas/BottomBar";
import { CanvasFlow, CanvasSsrShell } from "./canvas/CanvasFlow";
import { buildScopedServiceEdges } from "./canvas/group-layout";
import { arrivingNodes, buildStoreNodes, canvasPlacements, volumeTrays } from "./canvas/nodes";
import type { StoreCanvas } from "./canvas/types";
import { configTrays } from "#/modules/config-store/store-configs";
import { canvasQuery, requireView, useStoreView } from "#/modules/config-store/store-view.queries";
import { desiredReplicas } from "#/modules/config-store/replica-rows";
import { serviceChangeCount, serviceChanges, settingRowsByService, settingText } from "#/modules/config-store/store-services";
import { notSetVariables } from "#/modules/config-store/store-variables";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { RuntimeLensProvider } from "./canvas/RuntimeLensProvider";
import { StoreRenameLock } from "./StoreRenameLock";

const EMPTY_SETTING_ROWS = new Map<string, SettingRow>();
const EMPTY_POSITIONS: CanvasPosition[] = [];
const EMPTY_GROUPS: CanvasGroup[] = [];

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

type CanvasViewResult = ReturnType<typeof useStoreView<ReturnType<typeof canvasQuery>>>;

function canvasStore(
  canvasResult: CanvasViewResult,
  arriving: ReturnType<typeof useStorePendingNodes>["arriving"],
): StoreCanvas | null {
  // A deleted Environment goes from under the open page; the canvas just stops drawing.
  if (!canvasResult.ok && canvasResult.refusal.code === "not_found") {
    return null;
  }
  const canvas = requireView(canvasResult);
  const { services, settings, diff, namespace } = canvas;
  const volumes = { ...canvas.volumes, volumes: effectiveVolumes(canvas.volumes.volumes, services.services, settings) };
  const configListings = canvas.configs.configs;
  const configs = configTrays(services.services, configListings, diff);
  const rowsByService = settingRowsByService(settings);
  const { trays, unmounted } = volumeTrays(services.services, volumes.volumes, diff,
    (name) => replicaCount(rowsByService.get(name)?.get("replicas")));
  return {
    services: services.services.map((service) => {
      const changes = serviceChanges(diff, service.id);
      // What runs asks for the deployed count, not one the next Deploy would set.
      const serviceRows = rowsByService.get(service.name) ?? EMPTY_SETTING_ROWS;
      const row = serviceRows.get("replicas");
      const replicas = changes.get("replicas")?.before ?? row?.value ?? row?.default ?? 1;
      // Its containers are named by the deployed private DNS until the Deploy that changes it lands.
      const privateDns = settingText(changes.get("privateDns")?.before) || service.private_dns;
      return {
        service,
        changeCount: serviceChangeCount(diff, service.id),
        runtimeIdentity: `${namespace.namespace}/${privateDns}`,
        desiredReplicas: desiredReplicas(replicas),
        replicas: row?.value ?? row?.default ?? 1,
        trays: trays.get(service.id) ?? [],
        configTrays: configs.trays.get(service.id) ?? [],
        notSet: notSetVariables(serviceRows, changes),
      };
    }),
    volumes: volumes.volumes,
    configs: configListings,
    unmountedVolumes: unmounted,
    unmountedConfigs: configs.unmounted,
    diff,
    region: settings.region ?? DEFAULT_REGION,
    arriving: arrivingNodes(arriving, [...services.services, ...volumes.volumes, ...configListings]),
  };
}

function CanvasFlowShell({
  organizationId,
  environmentId,
  canvasPositions,
  canvasGroups,
  placements,
  store,
}: {
  organizationId: string;
  environmentId: string;
  canvasPositions: CanvasPosition[];
  canvasGroups: CanvasGroup[];
  placements: CanvasPlacement[];
  store: StoreCanvas;
}) {
  const router = useRouter();
  const [initial] = useState(() => {
    const nodes = buildStoreNodes(store, canvasPositions, environmentId, { groups: canvasGroups });
    const edges = buildScopedServiceEdges(store.services, canvasGroups, canvasPositions, null);
    const selectedNodeId = selectedNodeIdFromMatches(router.state.matches);
    return {
      nodes,
      edges,
      // A link to a node that isn't here (stale, deleted) shows the whole canvas, not an unfitted corner.
      fitView: !nodes.some((node) => node.id === selectedNodeId),
    };
  });

  return (
    <ReactFlowProvider
      defaultNodes={initial.nodes}
      defaultEdges={initial.edges}
      initialWidth={1200}
      initialHeight={800}
      fitView={initial.fitView}
      initialFitViewOptions={CANVAS_FIT_VIEW}
      initialMinZoom={CANVAS_MIN_ZOOM}
      initialMaxZoom={1.25}
      zIndexMode="manual"
    >
      <CanvasFlow
        organizationId={organizationId}
        environmentId={environmentId}
        canvasPositions={canvasPositions}
        canvasGroups={canvasGroups}
        placements={placements}
        store={store}
        initialNodes={initial.nodes}
        initialEdges={initial.edges}
      />
    </ReactFlowProvider>
  );
}

const CanvasWithData = memo(function CanvasWithData() {
  const scope = useCollectionScope();
  const { organizationSlug, projectSlug, environmentSlug } = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const { store: ref, environmentId } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const { organizationId } = useLoaderData({ from: "/_protected/cloud/$organizationSlug" });
  const canvasResult = useStoreView(organizationSlug, canvasQuery(ref));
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
  const hydrated = useHydrated();
  const pending = useStorePendingNodes(organizationSlug, ref);
  const arriving = useStructurallyShared(pending.arriving);
  const canvasPositions = useMemo(
    () => hydrated ? positionRows.map((row) => parseLiveQueryRow(canvasPositionSchema, row)) : EMPTY_POSITIONS,
    [hydrated, positionRows],
  );
  const canvasGroups = useMemo(
    () => hydrated ? groupRows.map((row) => parseLiveQueryRow(canvasGroupSchema, row)) : EMPTY_GROUPS,
    [hydrated, groupRows],
  );
  const computedStore = useMemo(
    () => hydrated ? canvasStore(canvasResult, arriving) : null,
    [hydrated, canvasResult, arriving],
  );
  const store = useStructurallyShared(computedStore);
  const placements = useMemo(() => store === null ? null : canvasPlacements(store, canvasPositions), [store, canvasPositions]);
  if (!hydrated) {
    if (!canvasResult.ok && canvasResult.refusal.code === "not_found") return <PendingCanvas />;
    const canvas = requireView(canvasResult);
    return <CanvasSsrShell services={canvas.services.services} />;
  }
  if (store === null || placements === null) return <PendingCanvas />;

  return (
    <CanvasFlowShell
      key={`${projectSlug}/${environmentSlug}`}
      organizationId={organizationId}
      environmentId={environmentId}
      canvasPositions={canvasPositions}
      canvasGroups={canvasGroups}
      placements={placements}
      store={store}
    />
  );
});

export function EnvironmentCanvasScene() {
  const { organizationSlug, projectSlug, environmentSlug } = useParams({
    from: ENVIRONMENT_ROUTE_FROM,
  });
  const canvasKey = `${organizationSlug}/${projectSlug}/${environmentSlug}`;
  const [bottomBarSlot, setBottomBarSlot] = useState<HTMLElement | null>(null);
  const openReview = useRef<(() => void) | null>(null);

  const canvas = useMemo(() => (
    <>
      <Suspense fallback={<PendingCanvas />}>
        <CanvasWithData key={canvasKey} />
      </Suspense>
      <div ref={setBottomBarSlot} className="contents" />
    </>
  ), [canvasKey]);

  return (
    <RuntimeLensProvider organizationSlug={organizationSlug}>
    <OpenReview.Provider value={openReview}>
    <BottomBarSlot.Provider value={bottomBarSlot}>
    <CanvasInspectorOverlay canvas={canvas}>
      <StoreRenameLock className="h-full"><Outlet /></StoreRenameLock>
    </CanvasInspectorOverlay>
    </BottomBarSlot.Provider>
    </OpenReview.Provider>
    </RuntimeLensProvider>
  );
}
