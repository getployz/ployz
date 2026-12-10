import { useMatch } from "@tanstack/react-router";
import { Schema } from "effect";

const ENVIRONMENT_SERVICE_ROUTE_ID =
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/services/$serviceId";
const ENVIRONMENT_RESOURCE_ROUTE_ID =
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/resources/$resourceId";

export type CanvasInspectorSelection = {
  selectedServiceId: string | null;
  selectedResourceId: string | null;
  /** Id of whichever node's inspector is open, regardless of node type. */
  selectedNodeId: string | null;
  isInspectorOpen: boolean;
};

const isServiceMatch = Schema.is(Schema.Struct({
  routeId: Schema.Literal(ENVIRONMENT_SERVICE_ROUTE_ID),
  params: Schema.Struct({ serviceId: Schema.String }),
}));
const isResourceMatch = Schema.is(Schema.Struct({
  routeId: Schema.Literal(ENVIRONMENT_RESOURCE_ROUTE_ID),
  params: Schema.Struct({ resourceId: Schema.String }),
}));

/** Reads the selected canvas node id from a snapshot of router matches without subscribing to navigation updates. */
export function selectedNodeIdFromMatches(matches: readonly unknown[]): string | null {
  let serviceId: string | null = null;
  let resourceId: string | null = null;
  for (const match of matches) {
    if (isServiceMatch(match)) serviceId = match.params.serviceId;
    else if (isResourceMatch(match)) resourceId = match.params.resourceId;
  }
  return serviceId ?? resourceId;
}

/**
 * Single source of truth for which canvas node's inspector is currently open.
 *
 * Every place that reacts to the inspector (layout, save bar, node centering)
 * should read from here instead of matching routes by hand, so adding a new
 * inspector route type only means editing this hook.
 */
export function useCanvasInspectorSelection(): CanvasInspectorSelection {
  const selectedServiceId = useMatch({
    from: ENVIRONMENT_SERVICE_ROUTE_ID,
    shouldThrow: false,
    select: (match) => match.params.serviceId,
  }) ?? null;
  const selectedResourceId = useMatch({
    from: ENVIRONMENT_RESOURCE_ROUTE_ID,
    shouldThrow: false,
    select: (match) => match.params.resourceId,
  }) ?? null;
  const selectedNodeId = selectedServiceId ?? selectedResourceId;

  return {
    selectedServiceId,
    selectedResourceId,
    selectedNodeId,
    isInspectorOpen: selectedNodeId != null,
  };
}

/**
 * Boolean selector for a single canvas node or tray: only the node losing selection and the node gaining it
 * re-render when the open inspector switches, never the rest of the canvas.
 */
export function useIsCanvasNodeSelected(nodeId: string): boolean {
  const isService = useMatch({
    from: ENVIRONMENT_SERVICE_ROUTE_ID,
    shouldThrow: false,
    select: (match) => match.params.serviceId === nodeId,
  }) ?? false;
  const isResource = useMatch({
    from: ENVIRONMENT_RESOURCE_ROUTE_ID,
    shouldThrow: false,
    select: (match) => match.params.resourceId === nodeId,
  }) ?? false;
  return isService || isResource;
}

/** Boolean selector for whether any inspector drawer is open: stays stable when switching between nodes. */
export function useHasCanvasInspectorSelection(): boolean {
  const hasService = useMatch({
    from: ENVIRONMENT_SERVICE_ROUTE_ID,
    shouldThrow: false,
    select: (match) => match.params.serviceId != null,
  }) ?? false;
  const hasResource = useMatch({
    from: ENVIRONMENT_RESOURCE_ROUTE_ID,
    shouldThrow: false,
    select: (match) => match.params.resourceId != null,
  }) ?? false;
  return hasService || hasResource;
}
