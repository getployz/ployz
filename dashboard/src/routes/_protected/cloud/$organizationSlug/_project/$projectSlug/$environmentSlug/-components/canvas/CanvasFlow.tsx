import { Fragment, lazy, memo, Suspense, use, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useUnchangedNodes } from "./stable-nodes";
import {
  Background,
  BackgroundVariant,
  MarkerType,
  type EdgeMouseHandler,
  type OnNodeDrag,
  ReactFlow,
  useReactFlow,
  useStore,
  useStoreApi,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { useHydrated, useLoaderData, useParams, useRouter } from "@tanstack/react-router";
import { useMediaQuery } from "#/hooks/use-media-query";
import { PlusIcon } from "lucide-react";
import {
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbLink,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
} from "#/components/ui/breadcrumb";
import { Button } from "#/components/ui/button";
import { prefersReducedMotion } from "#/lib/motion";
import { BottomBar } from "./BottomBar";
import { OnboardingReady } from "./OnboardingReady";
import { BrokenReferences } from "./broken-references";
import {
  CANVAS_MAX_ZOOM,
  CANVAS_MIN_ZOOM,
  GROUP_PAD_TOP,
  GROUP_PAD_X,
  SERVICE_NODE_HEIGHT,
  SERVICE_NODE_WIDTH,
  SNAP_GRID,
} from "./constants";
import { canvasNodeTypes } from "./canvas-node-types";
import { CanvasNodeList } from "./CanvasServiceList";
import { useCanvasPositionMutation, useKeepPlacements, type PositionWrite } from "./useCanvasPositionMutation";
import { fitViewport, useCanvasNavigation, viewportCenter } from "./useCanvasNavigation";
import { selectedNodeIdFromMatches, useCanvasInspectorSelection, useHasCanvasInspectorSelection } from "../useCanvasInspectorSelection";
import { useBlankServiceCreator, useOpenCreatedService } from "../../../../-components/service-create/useServiceCreator";
import { buildStoreNodes, canvasNodeOf, nodeSizes, SERVICE_EDGE_COLOR, SERVICE_EDGE_SHOWN_COLOR, storeNodeForSelection } from "./nodes";
import {
  buildScopedServiceEdges,
  computeGroupBounds,
  descendantGroupIds,
  descendantMembers,
  findDropTargetGroup,
  groupAncestorChain,
  isNodeVisibleInScope,
  planGroupRemovalReleases,
  resolveGroupSlotPosition,
  type GroupMemberNodeRect,
  type GroupRemovalLeafNode,
} from "./group-layout";
import { ServiceEdge } from "./ServiceEdge";
import { CanvasNodeStoreContext, CanvasNodeStoreProvider } from "./canvas-node-store";
import { useVolumeCreator } from "./useVolumeCreator";
import { useConfigCreator } from "./useConfigCreator";
import { useCanvasCreator } from "./useCanvasCreator";
import { ConfigCreatorDialog } from "./ConfigCreatorDialog";
import { useDeployPlanAhead } from "#/modules/deploy-approval/deploy-plan.queries";
import { useStoreChangeActions } from "./useStoreChangeActions";
import { useEnvironmentAsks, useStagedAuthors } from "./useStagedAuthors";
import { appliedQuery, canvasQuery, deploymentQuery, useCachedStoreView, useStoreDeployments } from "#/modules/config-store/store-view.queries";
import { appliedMessage } from "#/modules/config-store/store-applied";
import { deployWaits } from "#/modules/config-store/deploy-waits";
import { type ChangeGroup, nodeApplied, reviewGroups, shownNodeStatus } from "#/modules/config-store/store-deployments";
import { useImageStates, useSourceStates, withCommitRows } from "#/modules/config-store/store-freshness";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { mergeRestoreGroups } from "#/modules/volume-placement/volume-placement.review";
import { useStagedPlacements, useStorageSteps } from "#/modules/volume-placement/volume-placement.hooks";
import { CanvasContextMenu } from "../../../../-components/service-create/CanvasContextMenu";
import { useEnvironmentRenaming } from "../StoreRenameLock";
import { CanvasFinder } from "./CanvasFinder";
import { SyncButton } from "../sync/SyncButton";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { useStoreBusy, useStoreDiscarding } from "#/modules/config-store/store-pending";
import { VolumeCreatorDialog } from "./VolumeCreatorDialog";
import { useKeyboardFocusModality } from "../keyboard-focus-modality";
import { RuntimeLensContext } from "./RuntimeLensProvider";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { CanvasGroupsContext, type CanvasGroupMemberRef, type CanvasGroupsContextValue } from "./CanvasGroupsContext";
import { useCanvasGroupMutation } from "./useCanvasGroupMutation";
import { wouldCreateCanvasGroupCycle, type CanvasGroup } from "#/modules/canvas/canvas-groups";
import { canvasPositionKey, type CanvasPlacement, type CanvasPosition } from "#/modules/canvas/canvas-positions";
import type { CanvasPositionResourceType, CanvasRect, CanvasResourceNode, FlowPosition, StoreCanvas } from "./types";

const ServiceCreatorDialog = lazy(() => import("./ServiceCreatorDialog").then(({ ServiceCreatorDialog }) => ({ default: ServiceCreatorDialog })));

const arrowIn = (color: string) => ({ type: MarkerType.ArrowClosed, color, width: 32, height: 32, strokeWidth: 0 });
const DEFAULT_EDGE_OPTIONS = { markerEnd: arrowIn(SERVICE_EDGE_COLOR) };
const SHOWN_ARROW = arrowIn(SERVICE_EDGE_SHOWN_COLOR);

const canvasEdgeTypes = { service: ServiceEdge };
const PRO_OPTIONS = { hideAttribution: true };
const MOBILE_CANVAS = "(max-width: 860px)";
const KEEP_NODE_POINTER_EVENTS = () => {};
const EMPTY_FINDABLE_NODES: { id: string; name: string; type: "service" | "volume" | "config" }[] = [];
const EMPTY_NODES: CanvasResourceNode[] = [];
const EMPTY_EDGES: ReturnType<typeof buildScopedServiceEdges> = [];

/**
 * Lightweight SSR / pre-hydration shell matching the canvas toolbar and mobile service rows
 * without stringifying ReactFlow nodes or SVG edges into SSR HTML. Replaced upon client hydration.
 */
export function CanvasSsrShell({ services }: { services: readonly { id: string; name: string }[] }) {
  const hasSelection = useHasCanvasInspectorSelection();
  return (
    <div className="canvas-graph aria-busy:opacity-60" inert={hasSelection} aria-busy={false}>
      <div className="hidden h-full min-[861px]:block" />
      <div className="canvas-node-list absolute inset-0 overflow-y-auto px-4 pb-4 pt-16 min-[861px]:hidden">
        <div className="flex flex-col gap-3">
          {services.map((service) => (
            <div key={service.id} data-canvas-node={service.id} className="rounded-xl border bg-card px-4 py-3 text-sm font-medium">
              {service.name}
            </div>
          ))}
        </div>
      </div>
      <div className="pointer-events-none absolute top-4 right-4 flex items-center gap-2">
        <SyncButton />
        <CanvasFinder nodes={EMPTY_FINDABLE_NODES} />
        <Button className="pointer-events-auto">
          <PlusIcon data-icon="inline-start" />
          Create
        </Button>
      </div>
    </div>
  );
}

type CanvasGroupActions = Omit<CanvasGroupsContextValue, "groups" | "groupIdOf" | "editingGroupId" | "setEditingGroupId" | "activeGroupId">;

type ActiveDragSession = {
  nodeId: string;
  resourceType: CanvasPositionResourceType;
  startWorldPos: FlowPosition;
  frozenBounds: Map<string, CanvasRect>;
  descendantPositions: { resourceType: CanvasPositionResourceType; resourceId: string; x: number; y: number }[];
};

type CanvasFlowProps = {
  organizationId: string;
  environmentId: string;
  canvasPositions: CanvasPosition[];
  canvasGroups: CanvasGroup[];
  /** The nodes drawn without a stored place, where they are drawn; the canvas keeps those places. */
  placements: readonly CanvasPlacement[];
  store: StoreCanvas;
  initialNodes?: CanvasResourceNode[];
  initialEdges?: ReturnType<typeof buildScopedServiceEdges>;
};

export const CanvasFlow = memo(function CanvasFlow(props: CanvasFlowProps) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const environment = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM }).store;
  return (
    <CanvasNodeStoreProvider
      params={params}
      environmentId={props.environmentId}
      environment={environment}
    >
      <CanvasFlowContent {...props} />
    </CanvasNodeStoreProvider>
  );
});

const CanvasFlowContent = memo(function CanvasFlowContent({
  organizationId,
  environmentId,
  canvasPositions,
  canvasGroups,
  placements,
  store,
  initialNodes,
  initialEdges,
}: CanvasFlowProps) {
  const [flowReady, setFlowReady] = useState(false);
  // A Service link says why it exists while hovered, and stays saying it once clicked, until the pane is.
  const [hoveredEdge, setHoveredEdge] = useState<string | null>(null);
  const [pickedEdge, setPickedEdge] = useState<string | null>(null);
  const [activeGroupId, setActiveGroupId] = useState<string | null>(null);
  const [editingGroupId, setEditingGroupId] = useState<string | null>(null);
  const dragSessionRef = useRef<ActiveDragSession | null>(null);
  const nodeStore = use(CanvasNodeStoreContext);
  const router = useRouter();

  const validGroupIds = useMemo(() => new Set(canvasGroups.map((group) => group.id)), [canvasGroups]);
  const effectiveActiveGroupId = activeGroupId !== null && validGroupIds.has(activeGroupId) ? activeGroupId : null;

  useEffect(() => {
    if (activeGroupId !== null && !validGroupIds.has(activeGroupId)) {
      setActiveGroupId(null);
    }
  }, [activeGroupId, validGroupIds]);

  const hydrated = useHydrated();
  const mobile = useMediaQuery(MOBILE_CANVAS);
  const graphShown = hydrated && !mobile;
  const listShown = hydrated && mobile;

  const flow = useReactFlow<CanvasResourceNode>();
  const storeApi = useStoreApi<CanvasResourceNode>();
  const flowWidth = useStore((state) => state.width);
  const flowHeight = useStore((state) => state.height);

  const initialMountRef = useRef({
    store,
    canvasPositions,
    environmentId,
    canvasGroups,
    nodes: initialNodes,
    edges: initialEdges,
  });

  const canvasNodes = useUnchangedNodes(useMemo(
    () => {
      if (!graphShown) return EMPTY_NODES;
      const init = initialMountRef.current;
      if (
        init.nodes !== undefined &&
        effectiveActiveGroupId === null &&
        editingGroupId === null &&
        store === init.store &&
        canvasPositions === init.canvasPositions &&
        environmentId === init.environmentId &&
        canvasGroups === init.canvasGroups
      ) {
        return init.nodes;
      }
      return buildStoreNodes(store, canvasPositions, environmentId, {
        groups: canvasGroups,
        activeGroupId: effectiveActiveGroupId,
        editingGroupId,
      });
    },
    [graphShown, store, canvasPositions, environmentId, canvasGroups, effectiveActiveGroupId, editingGroupId],
  ));

  const syncedNodesRef = useRef<CanvasResourceNode[]>(canvasNodes);
  useLayoutEffect(() => {
    if (!graphShown) {
      syncedNodesRef.current = EMPTY_NODES;
      return;
    }
    if (dragSessionRef.current !== null) return;
    const state = storeApi.getState();
    // Skip redundant setNodes on initial mount when ReactFlowProvider already initialized the same nodes,
    // while still repopulating after a <ReactFlow> unmount/remount reset (mobile <-> desktop or StrictMode).
    if (syncedNodesRef.current === canvasNodes && state.hasDefaultNodes && state.nodes.length === canvasNodes.length) {
      return;
    }
    syncedNodesRef.current = canvasNodes;
    if (!state.hasDefaultNodes) storeApi.setState({ hasDefaultNodes: true });
    flow.setNodes(canvasNodes);
  }, [graphShown, canvasNodes, flow, storeApi]);

  const scopedEdges = useMemo(
    () => {
      if (!graphShown) return EMPTY_EDGES;
      const init = initialMountRef.current;
      if (
        init.edges !== undefined &&
        effectiveActiveGroupId === null &&
        store === init.store &&
        canvasPositions === init.canvasPositions &&
        canvasGroups === init.canvasGroups
      ) {
        return init.edges;
      }
      return buildScopedServiceEdges(store.services, canvasGroups, canvasPositions, effectiveActiveGroupId);
    },
    [graphShown, store, canvasGroups, canvasPositions, effectiveActiveGroupId],
  );

  const edges = useMemo(() => {
    if (hoveredEdge === null && pickedEdge === null) return scopedEdges;
    return scopedEdges.map((edge) => edge.type === "service" && (edge.id === hoveredEdge || edge.id === pickedEdge)
      ? { ...edge, markerEnd: SHOWN_ARROW, data: { ...edge.data, shown: true } } : edge);
  }, [scopedEdges, hoveredEdge, pickedEdge]);

  const syncedEdgesRef = useRef(edges);
  useLayoutEffect(() => {
    if (!graphShown) {
      syncedEdgesRef.current = EMPTY_EDGES;
      return;
    }
    const state = storeApi.getState();
    if (syncedEdgesRef.current === edges && state.hasDefaultEdges && state.edges.length === edges.length) {
      return;
    }
    syncedEdgesRef.current = edges;
    if (!state.hasDefaultEdges) storeApi.setState({ hasDefaultEdges: true });
    flow.setEdges(edges);
  }, [graphShown, edges, flow, storeApi]);

  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });

  const { savePositionsBatch } = useCanvasPositionMutation({
    ...params,
    organizationId,
  });
  const groupMutation = useCanvasGroupMutation({
    organizationId,
    organizationSlug: params.organizationSlug,
    environmentId,
    groups: canvasGroups,
  });

  useKeepPlacements(params.organizationSlug, environmentId, placements);

  const { sizeOf } = useMemo(() => nodeSizes(store), [store]);

  const worldPositionMap = useMemo(() => {
    const map = new Map<string, FlowPosition>();
    for (const placement of placements) map.set(canvasPositionKey(placement), { x: placement.x, y: placement.y });
    for (const position of canvasPositions) map.set(canvasPositionKey(position), { x: position.x, y: position.y });
    return map;
  }, [canvasPositions, placements]);

  const groupIdByKey = useSameMapWhileEqual(useMemo(() => {
    const map = new Map<string, string | null>();
    for (const position of canvasPositions) {
      if (position.resourceType === "group") continue;
      const valid = position.groupId !== null && validGroupIds.has(position.groupId) ? position.groupId : null;
      map.set(canvasPositionKey(position), valid);
    }
    return map;
  }, [canvasPositions, validGroupIds]));

  const currentBounds = useMemo(() => {
    const nodeRects = new Map<string, GroupMemberNodeRect>();
    for (const { service } of store.services) {
      const pos = worldPositionMap.get(canvasPositionKey({ resourceType: "service", resourceId: service.id })) ?? { x: 0, y: 0 };
      const size = sizeOf(service.id);
      nodeRects.set(service.id, { ...pos, ...size, groupId: groupIdByKey.get(canvasPositionKey({ resourceType: "service", resourceId: service.id })) ?? null });
    }
    for (const volume of store.unmountedVolumes) {
      const pos = worldPositionMap.get(canvasPositionKey({ resourceType: "volume", resourceId: volume.id })) ?? { x: 0, y: 0 };
      const size = sizeOf(volume.id);
      nodeRects.set(volume.id, { ...pos, ...size, groupId: groupIdByKey.get(canvasPositionKey({ resourceType: "volume", resourceId: volume.id })) ?? null });
    }
    for (const config of store.unmountedConfigs) {
      const pos = worldPositionMap.get(canvasPositionKey({ resourceType: "config", resourceId: config.id })) ?? { x: 0, y: 0 };
      const size = sizeOf(config.id);
      nodeRects.set(config.id, { ...pos, ...size, groupId: groupIdByKey.get(canvasPositionKey({ resourceType: "config", resourceId: config.id })) ?? null });
    }
    const groupPositions = new Map<string, FlowPosition>();
    for (const position of canvasPositions) {
      if (position.resourceType === "group") {
        groupPositions.set(position.resourceId, { x: position.x, y: position.y });
      }
    }
    return computeGroupBounds(canvasGroups, nodeRects, groupPositions);
  }, [store, worldPositionMap, sizeOf, groupIdByKey, canvasPositions, canvasGroups]);

  const resolveWorldPosition = (
    node: CanvasResourceNode,
    boundsSource: ReadonlyMap<string, CanvasRect> = dragSessionRef.current?.frozenBounds ?? currentBounds,
  ): FlowPosition => {
    if (!node.parentId) return { x: node.position.x, y: node.position.y };
    const parentRect = boundsSource.get(node.parentId);
    if (!parentRect) return { x: node.position.x, y: node.position.y };
    return {
      x: node.position.x + parentRect.x,
      y: node.position.y + parentRect.y,
    };
  };

  const groupIdOf = useMemo(
    () => (member: CanvasGroupMemberRef): string | null => groupIdByKey.get(canvasPositionKey(member)) ?? null,
    [groupIdByKey],
  );

  const pinGroupPositionIfEmptied = (leavingGroupId: string | null, leavingMemberKey: string, boundsSource: ReadonlyMap<string, CanvasRect>) => {
    if (leavingGroupId === null) return;
    const hasOtherChildGroup = canvasGroups.some((group) => group.parentGroupId === leavingGroupId);
    if (hasOtherChildGroup) return;
    const hasOtherMember = [...groupIdByKey.entries()].some(([key, gid]) => gid === leavingGroupId && key !== leavingMemberKey);
    if (hasOtherMember) return;
    const rect = boundsSource.get(leavingGroupId);
    if (!rect) return;
    savePositionsBatch([{
      environmentId,
      resourceType: "group",
      resourceId: leavingGroupId,
      x: rect.x,
      y: rect.y,
    }]);
  };

  const groupActions: CanvasGroupActions = {
    enterGroup: (groupId) => {
      setEditingGroupId(null);
      setActiveGroupId(groupId);
    },
    createGroupForNode: (member) => {
      const memberPos = worldPositionMap.get(canvasPositionKey(member)) ?? { x: 0, y: 0 };
      const currentGroupId = groupIdOf(member);
      const parentGroupId = currentGroupId ?? effectiveActiveGroupId;
      const newGroupId = groupMutation.createGroupForNodes({
        parentGroupId,
        position: { x: memberPos.x - GROUP_PAD_X, y: memberPos.y - GROUP_PAD_TOP },
        members: [{ resourceType: member.resourceType, resourceId: member.resourceId, x: memberPos.x, y: memberPos.y }],
      });
      setEditingGroupId(newGroupId);
    },
    createGroupForGroup: (childGroupId) => {
      const child = canvasGroups.find((group) => group.id === childGroupId);
      const childRect = currentBounds.get(childGroupId);
      const parentGroupId = child?.parentGroupId ?? effectiveActiveGroupId;
      const newGroupId = groupMutation.createGroupForNodes({
        parentGroupId,
        position: childRect ? { x: childRect.x - GROUP_PAD_X, y: childRect.y - GROUP_PAD_TOP } : undefined,
        childGroupIds: [childGroupId],
      });
      setEditingGroupId(newGroupId);
    },
    assignNodeToGroup: (member, targetGroupId) => {
      const key = canvasPositionKey(member);
      const memberPos = worldPositionMap.get(key) ?? { x: 0, y: 0 };
      const currentGroupId = groupIdOf(member);
      if (currentGroupId === targetGroupId) return;
      pinGroupPositionIfEmptied(currentGroupId, key, currentBounds);

      let nextPos = memberPos;
      if (targetGroupId !== null) {
        const memberRects: CanvasRect[] = [];
        const obstacles: CanvasRect[] = [];
        const collect = (resourceType: "service" | "volume" | "config", resourceId: string) => {
          const itemKey = canvasPositionKey({ resourceType, resourceId });
          if (itemKey === key) return;
          const pos = worldPositionMap.get(itemKey);
          if (!pos) return;
          const rect: CanvasRect = { ...pos, ...sizeOf(resourceId) };
          obstacles.push(rect);
          if (groupIdByKey.get(itemKey) === targetGroupId) memberRects.push(rect);
        };
        for (const { service } of store.services) collect("service", service.id);
        for (const volume of store.unmountedVolumes) collect("volume", volume.id);
        for (const config of store.unmountedConfigs) collect("config", config.id);
        for (const group of canvasGroups) {
          if (group.parentGroupId !== targetGroupId) continue;
          const rect = currentBounds.get(group.id);
          if (rect) {
            memberRects.push(rect);
            obstacles.push(rect);
          }
        }
        const slot = resolveGroupSlotPosition(currentBounds.get(targetGroupId), memberRects, sizeOf(member.resourceId), obstacles);
        if (slot) nextPos = slot;
      }

      groupMutation.assignNodesToGroup({
        groupId: targetGroupId,
        nodes: [{ resourceType: member.resourceType, resourceId: member.resourceId, x: nextPos.x, y: nextPos.y }],
      });
    },
    nestGroupInGroup: (groupId, parentGroupId) => {
      const parents = new Map(canvasGroups.map((group) => [group.id, group.parentGroupId]));
      if (wouldCreateCanvasGroupCycle(parents, groupId, parentGroupId)) return;
      groupMutation.updateGroup({ groupId, parentGroupId });
    },
    renameGroup: (groupId, name) => {
      groupMutation.updateGroup({ groupId, name });
    },
    setGroupColor: (groupId, color) => {
      groupMutation.updateGroup({ groupId, color });
    },
    toggleGroupCollapsed: (groupId) => {
      const group = canvasGroups.find((candidate) => candidate.id === groupId);
      if (!group) return;
      if (!group.collapsed) {
        const rect = currentBounds.get(groupId);
        if (rect) {
          savePositionsBatch([{
            environmentId,
            resourceType: "group",
            resourceId: groupId,
            x: rect.x,
            y: rect.y,
          }]);
        }
      }
      groupMutation.updateGroup({ groupId, collapsed: !group.collapsed });
    },
    removeGroup: (groupId) => {
      const target = canvasGroups.find((candidate) => candidate.id === groupId);
      if (!target) return;
      const leafNodes: GroupRemovalLeafNode[] = [];
      for (const { service } of store.services) {
        const key = canvasPositionKey({ resourceType: "service", resourceId: service.id });
        const pos = worldPositionMap.get(key) ?? { x: 0, y: 0 };
        leafNodes.push({ resourceType: "service", resourceId: service.id, ...pos, ...sizeOf(service.id), groupId: groupIdByKey.get(key) ?? null });
      }
      for (const volume of store.unmountedVolumes) {
        const key = canvasPositionKey({ resourceType: "volume", resourceId: volume.id });
        const pos = worldPositionMap.get(key) ?? { x: 0, y: 0 };
        leafNodes.push({ resourceType: "volume", resourceId: volume.id, ...pos, ...sizeOf(volume.id), groupId: groupIdByKey.get(key) ?? null });
      }
      for (const config of store.unmountedConfigs) {
        const key = canvasPositionKey({ resourceType: "config", resourceId: config.id });
        const pos = worldPositionMap.get(key) ?? { x: 0, y: 0 };
        leafNodes.push({ resourceType: "config", resourceId: config.id, ...pos, ...sizeOf(config.id), groupId: groupIdByKey.get(key) ?? null });
      }
      const groupPositions = new Map<string, FlowPosition>();
      for (const position of canvasPositions) {
        if (position.resourceType === "group") {
          groupPositions.set(position.resourceId, { x: position.x, y: position.y });
        }
      }

      const releasedPositions = planGroupRemovalReleases(groupId, canvasGroups, currentBounds, leafNodes, groupPositions);
      if (effectiveActiveGroupId === groupId) {
        setActiveGroupId(target.parentGroupId);
      }
      if (editingGroupId === groupId) {
        setEditingGroupId(null);
      }
      groupMutation.removeGroup({ groupId, releasedPositions });
    },
  };
  const latestGroupActions = useRef(groupActions);
  useLayoutEffect(() => {
    latestGroupActions.current = groupActions;
  });
  const groupsContextValue = useMemo<CanvasGroupsContextValue>(() => ({
    groups: canvasGroups,
    groupIdOf,
    editingGroupId,
    setEditingGroupId,
    activeGroupId: effectiveActiveGroupId,
    enterGroup: (groupId) => latestGroupActions.current.enterGroup(groupId),
    createGroupForNode: (member) => latestGroupActions.current.createGroupForNode(member),
    createGroupForGroup: (childGroupId) => latestGroupActions.current.createGroupForGroup(childGroupId),
    assignNodeToGroup: (member, groupId) => latestGroupActions.current.assignNodeToGroup(member, groupId),
    nestGroupInGroup: (groupId, parentGroupId) => latestGroupActions.current.nestGroupInGroup(groupId, parentGroupId),
    renameGroup: (groupId, name) => latestGroupActions.current.renameGroup(groupId, name),
    setGroupColor: (groupId, color) => latestGroupActions.current.setGroupColor(groupId, color),
    toggleGroupCollapsed: (groupId) => latestGroupActions.current.toggleGroupCollapsed(groupId),
    removeGroup: (groupId) => latestGroupActions.current.removeGroup(groupId),
  }), [canvasGroups, groupIdOf, editingGroupId, effectiveActiveGroupId]);

  const hasSelection = useHasCanvasInspectorSelection();

  // Fit viewport whenever the user drills into or out of a group scope.
  const previousScopeRef = useRef<string | null>(effectiveActiveGroupId);
  useEffect(() => {
    if (!graphShown || !flowReady) return;
    if (previousScopeRef.current === effectiveActiveGroupId) return;
    previousScopeRef.current = effectiveActiveGroupId;
    if (selectedNodeIdFromMatches(router.state.matches) !== null) return;
    if (!flowWidth || !flowHeight || canvasNodes.length === 0) return;
    void flow.setViewport(fitViewport(canvasNodes, flowWidth, flowHeight), {
      duration: prefersReducedMotion() ? 0 : 300,
    });
  }, [effectiveActiveGroupId, router, graphShown, flowReady, flowWidth, flowHeight, canvasNodes, flow]);

  const dragHandlersRef = useRef({
    onNodeDragStart: (_event: React.MouseEvent, _node: CanvasResourceNode) => {},
    onNodeDrag: (_event: React.MouseEvent, _node: CanvasResourceNode) => {},
    onNodeDragStop: (_event: React.MouseEvent, _node: CanvasResourceNode) => {},
  });
  useLayoutEffect(() => {
    dragHandlersRef.current = {
      onNodeDragStart: (_event, node) => {
        if (node.type === "pending") return;
        const frozenBounds = new Map(currentBounds);
        const startWorldPos = resolveWorldPosition(node, frozenBounds);
        const descendantPositions: ActiveDragSession["descendantPositions"] = [];

        if (node.type === "canvasGroup") {
          for (const member of descendantMembers(canvasGroups, canvasPositions, node.id)) {
            const pos = worldPositionMap.get(canvasPositionKey(member));
            if (pos) {
              descendantPositions.push({
                resourceType: member.resourceType,
                resourceId: member.resourceId,
                x: pos.x,
                y: pos.y,
              });
            }
          }
          for (const childId of descendantGroupIds(canvasGroups, node.id)) {
            const saved = worldPositionMap.get(canvasPositionKey({ resourceType: "group", resourceId: childId }));
            const rect = frozenBounds.get(childId);
            const pos = saved ?? (rect ? { x: rect.x, y: rect.y } : null);
            if (pos) {
              descendantPositions.push({ resourceType: "group", resourceId: childId, x: pos.x, y: pos.y });
            }
          }
        }

        dragSessionRef.current = {
          nodeId: node.id,
          resourceType: node.data.resourceType,
          startWorldPos,
          frozenBounds,
          descendantPositions,
        };
      },
      onNodeDrag: (_event, node) => {
        if (node.type === "pending") return;
        const session = dragSessionRef.current;
        if (!session) return;
        const worldPos = resolveWorldPosition(node, session.frozenBounds);
        const width = node.measured?.width ?? node.width ?? SERVICE_NODE_WIDTH;
        const height = node.measured?.height ?? node.height ?? SERVICE_NODE_HEIGHT;
        const center = { x: worldPos.x + width / 2, y: worldPos.y + height / 2 };
        const excludeGroupId = node.type === "canvasGroup" ? node.id : undefined;
        const hit = findDropTargetGroup(canvasGroups, session.frozenBounds, center, effectiveActiveGroupId, excludeGroupId);
        nodeStore?.setDropTargetGroup(hit?.id ?? null);
      },
      onNodeDragStop: (_event, node) => {
        if (node.type === "pending") return;
        const session = dragSessionRef.current;
        const hitBounds = session?.frozenBounds ?? currentBounds;
        const worldPos = resolveWorldPosition(node, hitBounds);
        dragSessionRef.current = null;
        nodeStore?.setDropTargetGroup(null);

        const width = node.measured?.width ?? node.width ?? SERVICE_NODE_WIDTH;
        const height = node.measured?.height ?? node.height ?? SERVICE_NODE_HEIGHT;
        const center = { x: worldPos.x + width / 2, y: worldPos.y + height / 2 };

        if (node.type === "canvasGroup") {
          const startPos = session?.startWorldPos ?? node.data.bounds;
          const dx = Math.round(worldPos.x - startPos.x);
          const dy = Math.round(worldPos.y - startPos.y);

          const hit = findDropTargetGroup(canvasGroups, hitBounds, center, effectiveActiveGroupId, node.id);
          const nextParentId = hit?.id ?? effectiveActiveGroupId;
          const oldParentId = node.data.group.parentGroupId;
          const parents = new Map(canvasGroups.map((group) => [group.id, group.parentGroupId]));
          const willReparent = nextParentId !== oldParentId && !wouldCreateCanvasGroupCycle(parents, node.id, nextParentId);

          const updates: PositionWrite[] = [];
          if (dx !== 0 || dy !== 0) {
            updates.push(
              {
                environmentId,
                resourceType: "group",
                resourceId: node.id,
                x: Math.round(worldPos.x),
                y: Math.round(worldPos.y),
              },
              ...(session?.descendantPositions ?? []).map((desc) => ({
                environmentId,
                resourceType: desc.resourceType,
                resourceId: desc.resourceId,
                x: Math.round(desc.x + dx),
                y: Math.round(desc.y + dy),
              })),
            );
          }

          if (willReparent && oldParentId !== null) {
            const hasOtherChildGroup = canvasGroups.some((group) => group.parentGroupId === oldParentId && group.id !== node.id);
            const hasOtherMember = [...groupIdByKey.values()].some((gid) => gid === oldParentId);
            if (!hasOtherChildGroup && !hasOtherMember) {
              const oldRect = hitBounds.get(oldParentId);
              if (oldRect) {
                updates.push({
                  environmentId,
                  resourceType: "group",
                  resourceId: oldParentId,
                  x: oldRect.x,
                  y: oldRect.y,
                });
              }
            }
          }

          if (willReparent || updates.length > 0) {
            groupMutation.updateGroup({
              groupId: node.id,
              parentGroupId: willReparent ? nextParentId : undefined,
              positions: updates.map(({ resourceType, resourceId, x, y }) => ({ resourceType, resourceId, x, y })),
            });
          } else {
            syncedNodesRef.current = canvasNodes;
            flow.setNodes(canvasNodes);
          }
          return;
        }

        const hit = findDropTargetGroup(canvasGroups, hitBounds, center, effectiveActiveGroupId);
        const nextGroupId = hit?.id ?? effectiveActiveGroupId;
        const member: CanvasGroupMemberRef = { resourceType: node.data.resourceType, resourceId: node.data.resourceId };
        const currentGroupId = groupIdOf(member);

        if (nextGroupId !== currentGroupId) {
          pinGroupPositionIfEmptied(currentGroupId, canvasPositionKey(member), hitBounds);
          groupMutation.assignNodesToGroup({
            groupId: nextGroupId,
            nodes: [{
              resourceType: member.resourceType,
              resourceId: member.resourceId,
              x: Math.round(worldPos.x),
              y: Math.round(worldPos.y),
            }],
          });
          return;
        }

        const nextX = Math.round(worldPos.x);
        const nextY = Math.round(worldPos.y);
        const startPos = session?.startWorldPos;
        if (!startPos || nextX !== Math.round(startPos.x) || nextY !== Math.round(startPos.y)) {
          savePositionsBatch([{
            environmentId,
            resourceType: member.resourceType,
            resourceId: member.resourceId,
            x: nextX,
            y: nextY,
          }]);
        } else {
          syncedNodesRef.current = canvasNodes;
          flow.setNodes(canvasNodes);
        }
      },
    };
  });

  const onNodeDragStart: OnNodeDrag<CanvasResourceNode> = useCallback((event, node) => {
    dragHandlersRef.current.onNodeDragStart(event, node);
  }, []);
  const onNodeDrag: OnNodeDrag<CanvasResourceNode> = useCallback((event, node) => {
    dragHandlersRef.current.onNodeDrag(event, node);
  }, []);
  const onNodeDragStop: OnNodeDrag<CanvasResourceNode> = useCallback((event, node) => {
    dragHandlersRef.current.onNodeDragStop(event, node);
  }, []);
  const handleFlowInit = useCallback(() => setFlowReady(true), []);
  const handleEdgeMouseEnter: EdgeMouseHandler = useCallback((_, edge) => setHoveredEdge(edge.id), []);
  const handleEdgeMouseLeave = useCallback(() => setHoveredEdge(null), []);
  const handleEdgeClick: EdgeMouseHandler = useCallback((_, edge) => {
    setPickedEdge((current) => edge.type === "service" && edge.id !== current ? edge.id : null);
  }, []);
  const handlePaneClick = useCallback(() => {
    setPickedEdge(null);
    setEditingGroupId(null);
  }, []);

  const renaming = useEnvironmentRenaming();
  const findableNodes = useMemo(() => [
    ...store.services.map(({ service }) => ({ id: service.id, name: service.name, type: "service" as const })),
    ...store.volumes.map((volume) => ({ id: volume.id, name: volume.name, type: "volume" as const })),
    ...store.configs.map((config) => ({ id: config.id, name: config.name, type: "config" as const })),
  ], [store.services, store.volumes, store.configs]);
  const getViewportCenter = useCallback(() => viewportCenter(flow), [flow]);
  useKeyboardFocusModality();
  const creator = useCanvasCreator(getViewportCenter);
  const [serviceCreatorOpened, setServiceCreatorOpened] = useState(false);
  if (creator.open === "service" && !serviceCreatorOpened) setServiceCreatorOpened(true);
  const openCreated = useOpenCreatedService(params);
  const createBlankService = useBlankServiceCreator(params, environmentId, effectiveActiveGroupId);
  const createVolume = useVolumeCreator(params.organizationSlug, environmentId, effectiveActiveGroupId);
  const createConfig = useConfigCreator(params, environmentId, effectiveActiveGroupId);

  const breadcrumbChain = useMemo(
    () => groupAncestorChain(canvasGroups, effectiveActiveGroupId),
    [canvasGroups, effectiveActiveGroupId],
  );

  return (
    <CanvasGroupsContext.Provider value={groupsContextValue}>
      <CanvasSelectionController
        canvasNodes={canvasNodes}
        store={store}
        groupIdByKey={groupIdByKey}
        canvasGroups={canvasGroups}
        effectiveActiveGroupId={effectiveActiveGroupId}
        setActiveGroupId={setActiveGroupId}
        flowReady={graphShown && flowReady}
      />
      <div className="canvas-graph aria-busy:opacity-60" inert={hasSelection || renaming} aria-busy={renaming}>
      <div className="hidden h-full min-[861px]:block">
        {graphShown ? (
          <CanvasContextMenu
            nodes={store}
            onCreateFromPanel={(panel) => creator.openAtLastRightClick("service", panel)}
            onCreateBlank={() => createBlankService(creator.placeAtLastRightClick())}
            onCreateVolume={() => creator.openAtLastRightClick("volume")}
            onCreateConfig={() => creator.openAtLastRightClick("config")}
          >
            <ReactFlow
              key={`${params.projectSlug}/${params.environmentSlug}`}
              defaultEdgeOptions={DEFAULT_EDGE_OPTIONS}
              edgeTypes={canvasEdgeTypes}
              nodeTypes={canvasNodeTypes}
              onlyRenderVisibleElements
              elementsSelectable={false}
              nodesFocusable={false}
              zIndexMode="manual"
              proOptions={PRO_OPTIONS}
              snapToGrid
              snapGrid={SNAP_GRID}
              minZoom={CANVAS_MIN_ZOOM}
              maxZoom={CANVAS_MAX_ZOOM}
              onInit={handleFlowInit}
              onNodeClick={KEEP_NODE_POINTER_EVENTS}
              onNodeDragStart={onNodeDragStart}
              onNodeDrag={onNodeDrag}
              onNodeDragStop={onNodeDragStop}
              onPaneContextMenu={creator.onPaneContextMenu}
              onEdgeMouseEnter={handleEdgeMouseEnter}
              onEdgeMouseLeave={handleEdgeMouseLeave}
              onEdgeClick={handleEdgeClick}
              onPaneClick={handlePaneClick}
            >
              <Background variant={BackgroundVariant.Dots} gap={16} size={1} />
            </ReactFlow>
          </CanvasContextMenu>
        ) : null}
      </div>
      {listShown && <CanvasNodeList store={store} />}
      {breadcrumbChain.length > 0 && (
        <div
          className="absolute top-4 left-1/2 z-20 -translate-x-1/2 rounded-lg border border-border bg-background/95 px-3 py-1.5 shadow-sm backdrop-blur-xs"
        >
          <Breadcrumb>
            <BreadcrumbList>
              <BreadcrumbItem>
                <BreadcrumbLink
                  render={
                    <button
                      type="button"
                      onClick={() => setActiveGroupId(null)}
                      className="rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    />
                  }
                >
                  All services
                </BreadcrumbLink>
              </BreadcrumbItem>
              {breadcrumbChain.map((group, index) => {
                const isLast = index === breadcrumbChain.length - 1;
                return (
                  <Fragment key={group.id}>
                    <BreadcrumbSeparator />
                    <BreadcrumbItem>
                      {isLast ? (
                        <BreadcrumbPage>{group.name}</BreadcrumbPage>
                      ) : (
                        <BreadcrumbLink
                          render={
                            <button
                              type="button"
                              onClick={() => setActiveGroupId(group.id)}
                              className="rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"
                            />
                          }
                        >
                          {group.name}
                        </BreadcrumbLink>
                      )}
                    </BreadcrumbItem>
                  </Fragment>
                );
              })}
            </BreadcrumbList>
          </Breadcrumb>
        </div>
      )}
      <div className="pointer-events-none absolute top-4 right-4 flex items-center gap-2">
        <SyncButton />
        <CanvasFinder nodes={findableNodes} />
        <Button
          className="pointer-events-auto"
          onClick={() => creator.openAtCenter("service")}
        >
          <PlusIcon data-icon="inline-start" />
          Create
        </Button>
      </div>
      </div>

      <StoreBottomBar store={store} />

      {serviceCreatorOpened && <Suspense>
        <ServiceCreatorDialog
          open={creator.open === "service"}
          onOpenChange={(open) => creator.setOpen("service", open)}
          panel={creator.panel}
          position={creator.position}
          groupId={effectiveActiveGroupId}
          params={params}
          onCreateVolume={() => creator.switchTo("volume")}
          onCreateConfig={() => creator.switchTo("config")}
          onCreated={async (created, stillHere) => {
            creator.setOpen("service", false);
            if (stillHere && !created.grouped) await openCreated(created);
          }}
        />
      </Suspense>}
      <VolumeCreatorDialog
        organizationSlug={params.organizationSlug}
        open={creator.open === "volume"}
        onOpenChange={(open) => creator.setOpen("volume", open)}
        position={creator.position}
        onCreate={createVolume}
      />
      <ConfigCreatorDialog open={creator.open === "config"} onOpenChange={(open) => creator.setOpen("config", open)}
        onCreate={(name) => createConfig(name, creator.position)} />
    </CanvasGroupsContext.Provider>
  );
});

/**
 * Isolates inspector-selection subscriptions (group drill-in, panning focus node into view, width refit)
 * so switching between Service A -> Service B never re-renders `CanvasFlow` or `<ReactFlow>`.
 */
function CanvasSelectionController({
  canvasNodes,
  store,
  groupIdByKey,
  canvasGroups,
  effectiveActiveGroupId,
  setActiveGroupId,
  flowReady,
}: {
  canvasNodes: readonly CanvasResourceNode[];
  store: StoreCanvas;
  groupIdByKey: ReadonlyMap<string, string | null>;
  canvasGroups: readonly CanvasGroup[];
  effectiveActiveGroupId: string | null;
  setActiveGroupId: (id: string | null) => void;
  flowReady: boolean;
}) {
  const { selectedNodeId } = useCanvasInspectorSelection();

  useEffect(() => {
    if (selectedNodeId === null) return;
    if (canvasNodeOf(canvasNodes, selectedNodeId) !== null) return;
    const target = storeNodeForSelection(store, selectedNodeId);
    if (!target) return;
    const targetGroupId = groupIdByKey.get(canvasPositionKey(target)) ?? null;
    if (isNodeVisibleInScope(canvasGroups, targetGroupId, effectiveActiveGroupId)) return;
    setActiveGroupId(targetGroupId);
  }, [selectedNodeId, canvasNodes, store, groupIdByKey, canvasGroups, effectiveActiveGroupId, setActiveGroupId]);

  const focusNodeId = selectedNodeId === null ? null : canvasNodeOf(canvasNodes, selectedNodeId) ?? selectedNodeId;
  const focusNode = canvasNodes.find((node) => node.id === focusNodeId);
  const focusPositionKey = focusNode ? `${focusNode.position.x}:${focusNode.position.y}` : null;
  useCanvasNavigation(focusNodeId, focusPositionKey, flowReady);
  useRefitOnWidthChange(flowReady && !focusNode);
  return null;
}

function useSameMapWhileEqual<K, V>(next: ReadonlyMap<K, V>): ReadonlyMap<K, V> {
  const last = useRef(next);
  const previous = last.current;
  const kept = previous.size === next.size && [...next].every(([key, value]) => previous.has(key) && previous.get(key) === value) ? previous : next;
  useLayoutEffect(() => {
    last.current = kept;
  });
  return kept;
}

/**
 * Opening or closing the agent narrows or widens the canvas, and React Flow keeps its viewport. Each time it measures a
 * new width, fit the canvas again, unless a node holds the view. Keyed on the width alone: a quick open and close can
 * land before React Flow measures, so the agent's state says nothing about which width the view was fitted to. Not
 * `fitView`: over controlled nodes it waits for a node change that never comes.
 */
function useRefitOnWidthChange(enabled: boolean) {
  const width = useStore((state) => state.width);
  const height = useStore((state) => state.height);
  const flow = useReactFlow<CanvasResourceNode>();
  const fittedWidth = useRef(width);
  useEffect(() => {
    // Below the desktop breakpoint the canvas is hidden and measures 0; keep the last real width so the way back refits.
    if (!width) return;
    const previous = fittedWidth.current;
    fittedWidth.current = width;
    if (!previous || previous === width || !enabled) return;
    const nodes = flow.getNodes();
    if (!nodes.length) return;
    void flow.setViewport(fitViewport(nodes, width, height), { duration: prefersReducedMotion() ? 0 : 360 });
  }, [width, height, enabled, flow]);
}

/**
 * The bottom bar over the Config Store: the Store's review in Details, Deploy, Save without deploying and Discard
 * through its write queue, and the Environment's in-flight Deployment, whether the CLI or this tab admitted it.
 */
function StoreBottomBar({ store }: { store: StoreCanvas }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const ref = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM }).store;
  const { onboarding } = useLoaderData({ from: "/_protected/cloud/$organizationSlug" });
  const { diff } = store;
  const placements = useStagedPlacements(params.organizationSlug, ref, diff.environment.id, store.volumes);
  const storeGroups = reviewGroups(diff, store.services.map(({ service }) => service), store.region);
  const removed = (diff.effects ?? []).flatMap((effect) => (effect.kind === "removes_service" || effect.kind === "deletes_volume") && effect.name !== undefined ? [effect.name] : []);
  const [admitted, setAdmitted] = useState<string | null>(null);
  const { asks } = useEnvironmentAsks(params.organizationSlug, diff.environment.id);
  const actions = useStoreChangeActions(params.organizationSlug, ref, diff.version, setAdmitted, placements.loss, removed);
  const deployments = useStoreDeployments(params.organizationSlug, ref).data.pages[0];
  const listed = admitted !== null && [...deployments?.in_flight ?? [], ...deployments?.deployments ?? [], ...deployments?.latest ? [deployments.latest] : []].some(({ id }) => id === admitted);
  useEffect(() => {
    if (listed) setAdmitted(null);
  }, [listed]);
  const { noServers } = use(RuntimeLensContext);
  const { machines, volumeCopies } = useRuntimeLens(params.organizationSlug);
  const storage = useStorageSteps(params.organizationSlug);
  const progress = useServiceProgress(params.organizationSlug, [...deployments?.in_flight ?? []].reverse().find((deployment) => deployment.status === "running")?.id ?? null);
  const waits = deployWaits({
    services: store.services.map(({ service, replicas }) => ({ name: service.name, replicas })),
    home: store.region, volumes: store.volumes, copies: volumeCopies, servers: machines,
  });
  const canvas = useCachedStoreView(params.organizationSlug, canvasQuery(ref));
  const waiting = canvas?.ok ? [...canvas.value.rule.sources, ...canvas.value.rule.images ?? []].filter((source) => source.paused).map((source) => source.service) : [];
  const waitingIds = store.services.flatMap(({ service }) => waiting.includes(service.private_dns) ? [service.id] : []);
  const sources = new Map([...useSourceStates(params.organizationSlug, ref)]
    .map(([id, state]): [string, typeof state] => [id, waitingIds.includes(id) ? { ...state, auto_deploy: false } : state]));
  const images = useImageStates(params.organizationSlug, ref);
  const draftCount = diff.draft_count ?? (diff.holds_staged ? 0 : diff.total_count);
  const hasSomethingToSave = draftCount > 0;
  const staged = mergeRestoreGroups(storeGroups, placements.groups);
  const deploysAnyway = hasSomethingToSave || staged.some((group) => group.changeCount > 0);
  const notPushedSoon = new Map([...sources].filter(([, state]) => !state.auto_deploy));
  const { groups, authors } = useStagedAuthors({
    organizationSlug: params.organizationSlug, environmentId: diff.environment.id,
    groups: withCommitRows(staged, deploysAnyway ? sources : notPushedSoon, images), staged: diff.staged_by ?? [], asks, discard: (paths) => actions.discardPaths(paths).then(() => undefined),
  });
  const appliedView = useCachedStoreView(params.organizationSlug, appliedQuery(ref));
  const lastDeployedAt = deployments === undefined ? undefined
    : Math.max(-Infinity, ...[deployments.latest, ...deployments.in_flight].flatMap((deployment) => deployment ? [deployment.admitted_at] : []));
  const discardNode = (group: ChangeGroup) => group.owner === "placement" ? placements.discard(group.nodeId) : actions.discard(group.discardPath, group.discardTarget);
  const writer = useStoreWriter(params.organizationSlug);
  const stagedCount = placements.groups.reduce((count, group) => count + group.changeCount, draftCount);
  const undeployedSave = draftCount === 0 && diff.total_count > 0 ? diff.saved : null;
  const moved = groups.filter((group) => group.rows.some((row) => row.row === null && /^(commit|image):/.test(row.changeKey))).map((group) => group.nodeName);
  const busy = useStoreBusy(params.organizationSlug, ref);
  const discarding = useStoreDiscarding(params.organizationSlug, ref);
  const shipping = useRef(false);
  const plain = stagedCount > 0 || undeployedSave !== null || waiting.length > 0 || moved.length === 0
    || (deployments?.in_flight ?? []).length > 0;
  const warmDeployPlan = useDeployPlanAhead(params.organizationSlug, ref, diff.version, plain && (stagedCount > 0 || undeployedSave !== null || moved.length > 0));
  const deploy: typeof actions.deploy = (message, choice) => {
    if (plain) return actions.deploy(message, choice);
    if (shipping.current) return;
    shipping.current = true;
    void Promise.all(moved.map((service) => {
      const id = crypto.randomUUID();
      return writer.commit({ command: "admit", admit: "latest", id, environment: ref, services: [service], message: message?.trim() || null })
        .then(() => id, () => null);
    })).then((ids) => {
      const first = ids.find((id) => id !== null);
      if (first) setAdmitted(first);
    }).finally(() => { shipping.current = false; });
  };
  if (onboarding) {
    const deployable = changes(groups) > 0 || undeployedSave !== null;
    return (
      <>
        <OnboardingReady
          environment={ref}
          environmentId={diff.environment.id}
          services={store.services.map(({ service }) => service)}
          awaiting={store.services.flatMap(({ service, notSet }) => notSet.map((key) => ({ service: service.name, key })))}
          empty={store.services.length === 0}
          undeployed={deployable}
          admitting={busy.has("saving") || busy.has("deploying") || actions.preparingDeploy || actions.signing || actions.review !== null}
          inFlight={deployments?.in_flight ?? []}
          latest={deployments?.latest}
          progress={progress}
          noServers={noServers}
          onDeploy={() => deploy("", { noPrune: false })}
        />
        {actions.dialog}
      </>
    );
  }
  return (
    <>
      <BottomBar
        groups={groups}
        totalChanges={changes(groups)}
        stagedChanges={stagedCount}
        moves={changes(groups) - changes(staged)}
        waits={waits}
        undeployedSave={undeployedSave}
        ranNothingSave={diff.saved_ran_nothing ? diff.saved : null}
        notSet={store.services.reduce((count, service) => count + service.notSet.length, 0)}
        canSave={hasSomethingToSave}
        onDeploy={deploy}
        onWarmDeploy={warmDeployPlan}
        onSave={actions.save}
        // The Store goes first, at the version the user sees: a staged restore's own discard writes the Store too.
        onDiscardAll={() => placements.discardAll(() =>
          storeGroups.length > 0 || diff.total_count > 0 ? actions.discard(null, "review") : Promise.resolve(undefined))}
        onDiscardNode={discardNode}
        onDiscardRow={(group, path) => group.owner === "placement" ? placements.undo(group.nodeId, path)
          : actions.discard(path, group.rows.find((row) => row.path === path)?.discardTarget)}
        active={deployments?.in_flight ?? []}
        latest={deployments?.latest}
        storage={storage}
        progress={progress}
        after={diff.broken?.length ? <BrokenReferences broken={diff.broken} /> : undefined}
        noServers={noServers}
        busy={busy}
        preparingDeploy={actions.preparingDeploy}
        queued={busy.has("deploying") || admitted !== null}
        admitted={admitted}
        signing={actions.signing}
        review={actions.review}
        discarding={discarding}
        suggestedMessage={appliedMessage(appliedView?.ok ? appliedView.value.applied : null, lastDeployedAt)}
        authors={authors}
      />
      {actions.dialog}
    </>
  );
}

const changes = (groups: readonly ChangeGroup[]) => groups.reduce((count, group) => count + group.changeCount, 0);

function useServiceProgress(organizationSlug: string, deploymentId: string | null) {
  const view = useCachedStoreView(organizationSlug, deploymentId === null ? null : deploymentQuery(deploymentId));
  return (id: string) => {
    if (id !== deploymentId || view?.ok !== true) return null;
    const services = view.value.nodes.flatMap((node) => node.type === "service" ? [node] : []);
    const done = services.filter((node) => nodeApplied(shownNodeStatus(node))).length;
    const current = services.find((node) => node.rows.some((row) => row.state === "running")) ?? services.find((node) => node.outcome === "pending");
    return current === undefined ? null : `Deploying ${current.name} · ${Math.min(done + 1, services.length)} of ${services.length}`;
  };
}
