import { useEffect, useRef, useState } from "react";
import {
  getViewportForBounds,
  useNodesInitialized,
  useReactFlow,
} from "@xyflow/react";
import {
  CANVAS_FIT_VIEW,
  CANVAS_MAX_ZOOM,
  CANVAS_MIN_ZOOM,
  SERVICE_NODE_WIDTH,
  SERVICE_NODE_HEIGHT,
} from "./constants";
import type { CanvasResourceNode, FlowPosition } from "./types";

import { prefersReducedMotion } from "#/lib/motion";

const UNSET = Symbol("canvas-nav-unset");
const CANVAS_INSPECTOR_PANE_SELECTOR = "[data-canvas-inspector-pane]";
const CANVAS_INSPECTOR_FULL_WIDTH_RATIO = 0.9;
const PAN_DURATION_MS = 180;
const PAN_EPSILON_PX = 1;
const ZOOM_EPSILON = 0.001;

function getCanvasInspectorGeometryKey() {
  const wrapper = document.querySelector<HTMLElement>(".react-flow");
  const inspectorPane = document.querySelector<HTMLElement>(
    CANVAS_INSPECTOR_PANE_SELECTOR,
  );
  const flowWidth = Math.round(
    wrapper?.getBoundingClientRect().width ?? window.innerWidth,
  );
  const paneWidth = Math.round(
    inspectorPane?.getBoundingClientRect().width ?? 0,
  );
  const controls = wrapper?.closest(".environment-canvas-scene")
    ?.querySelector<HTMLElement>(".bottom-bar");

  return `${flowWidth}:${paneWidth}:${wrapper?.clientHeight ?? 0}:${controls?.offsetHeight ?? 0}`;
}

function useCanvasInspectorGeometryVersion(enabled: boolean) {
  const [version, setVersion] = useState(0);

  useEffect(() => {
    if (!enabled) {
      return;
    }

    let previousGeometryKey: string | null = null;
    let frameId: number | null = null;

    function notifyGeometryChanged() {
      if (frameId != null) {
        return;
      }

      frameId = window.requestAnimationFrame(() => {
        frameId = null;
        const nextGeometryKey = getCanvasInspectorGeometryKey();

        if (previousGeometryKey === null) {
          previousGeometryKey = nextGeometryKey;
          return;
        }

        if (nextGeometryKey === previousGeometryKey) {
          return;
        }

        previousGeometryKey = nextGeometryKey;
        setVersion((currentVersion) => currentVersion + 1);
      });
    }

    const observer =
      "ResizeObserver" in globalThis
        ? new ResizeObserver(notifyGeometryChanged)
        : null;
    const wrapper = document.querySelector<HTMLElement>(".react-flow");
    const inspectorPane = document.querySelector<HTMLElement>(
      CANVAS_INSPECTOR_PANE_SELECTOR,
    );

    if (wrapper) {
      observer?.observe(wrapper);
    }

    if (inspectorPane) {
      observer?.observe(inspectorPane);
    }

    window.addEventListener("resize", notifyGeometryChanged);

    return () => {
      if (frameId != null) {
        window.cancelAnimationFrame(frameId);
      }

      observer?.disconnect();
      window.removeEventListener("resize", notifyGeometryChanged);
    };
  }, [enabled]);

  return version;
}

export function getNodePanDelta(start: number, size: number, available: number) {
  const margin = 24;
  if (size > available - margin * 2) {
    return (available - size) / 2 - start;
  }
  return Math.max(margin - start, Math.min(0, available - margin - start - size));
}

type Viewport = { x: number; y: number; zoom: number };
type Box = { x: number; y: number; width: number; height: number };

/**
 * The viewport that brings a box of flow coordinates into the visible `width` × `height`: zoomed out only as far as the
 * box needs (never below `minZoom`, never in), then panned the least that shows it.
 */
export function viewportShowing(viewport: Viewport, box: Box, width: number, height: number, minZoom: number): Viewport {
  const margin = 24 * 2;
  const zoom = Math.max(minZoom, Math.min(viewport.zoom, (width - margin) / box.width, (height - margin) / box.height));
  return {
    zoom,
    x: viewport.x + getNodePanDelta(box.x * zoom + viewport.x, box.width * zoom, width),
    y: viewport.y + getNodePanDelta(box.y * zoom + viewport.y, box.height * zoom, height),
  };
}

function worldPositionOf(node: CanvasResourceNode, byId: ReadonlyMap<string, CanvasResourceNode>): FlowPosition {
  let x = node.position.x;
  let y = node.position.y;
  const visited = new Set<string>([node.id]);
  let parentId = node.parentId;
  while (parentId && !visited.has(parentId)) {
    const parent = byId.get(parentId);
    if (!parent) break;
    visited.add(parentId);
    x += parent.position.x;
    y += parent.position.y;
    parentId = parent.parentId;
  }
  return { x, y };
}

export function nodesBox(nodes: readonly CanvasResourceNode[]): Box {
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const positioned = nodes.map((node) => ({ node, pos: worldPositionOf(node, byId) }));
  const x = Math.min(...positioned.map(({ pos }) => pos.x));
  const y = Math.min(...positioned.map(({ pos }) => pos.y));
  return {
    x, y,
    width: Math.max(...positioned.map(({ node, pos }) => pos.x + (node.measured?.width ?? node.width ?? SERVICE_NODE_WIDTH))) - x,
    height: Math.max(...positioned.map(({ node, pos }) => pos.y + (node.measured?.height ?? node.height ?? SERVICE_NODE_HEIGHT))) - y,
  };
}

/** The viewport that fits every node and the copies hung under it into a `width` × `height` canvas. */
export function fitViewport(nodes: readonly CanvasResourceNode[], width: number, height: number): Viewport {
  return getViewportForBounds(nodesBox(nodes), width, height, CANVAS_MIN_ZOOM, CANVAS_MAX_ZOOM, CANVAS_FIT_VIEW.padding);
}

/**
 * The viewport, from `from`, that brings nodes into the canvas area the inspector pane leaves visible; `from` itself when
 * there are none. Null while no pane leaves room for them.
 */
function revealNodes(nodes: readonly CanvasResourceNode[], from: Viewport): Viewport | null {
  if (!nodes.length) return from;
  const wrapper = document.querySelector<HTMLElement>(".react-flow");
  const pane = document.querySelector<HTMLElement>(CANVAS_INSPECTOR_PANE_SELECTOR);
  if (!wrapper || !pane || pane.dataset["takeover"] === "true") return null;
  if (pane.offsetWidth / wrapper.clientWidth >= CANVAS_INSPECTOR_FULL_WIDTH_RATIO) {
    return null;
  }
  const controls = wrapper.closest(".environment-canvas-scene")
    ?.querySelector<HTMLElement>(".bottom-bar");
  return viewportShowing(from, nodesBox(nodes), wrapper.clientWidth - pane.offsetWidth,
    wrapper.clientHeight - (controls?.offsetHeight ?? 0), CANVAS_MIN_ZOOM);
}

export function viewportCenter(flow: Pick<ReturnType<typeof useReactFlow<CanvasResourceNode>>, "getViewport">): FlowPosition {
  const viewport = flow.getViewport();
  const wrapper = document.querySelector(".react-flow");
  const w = wrapper?.clientWidth ?? 800;
  const h = wrapper?.clientHeight ?? 600;
  return {
    x: (w / 2 - viewport.x) / viewport.zoom,
    y: (h / 2 - viewport.y) / viewport.zoom,
  };
}

/**
 * Keeps the canvas focus in view beside the inspector pane: the node that shows the selection (`focusNodeId`, at
 * `focusPositionKey`). It is brought into view when it opens, when the node moves, and when the pane resizes; closing
 * a node's drawer fits the whole canvas again.
 */
export function useCanvasNavigation(
  focusNodeId: string | null,
  focusPositionKey: string | null,
  flowReady: boolean,
) {
  const flow = useReactFlow<CanvasResourceNode>();
  const nodesInitialized = useNodesInitialized();
  const geometryVersion = useCanvasInspectorGeometryVersion(flowReady && focusNodeId !== null);
  const previousFocusNodeId = useRef<string | null | symbol>(UNSET);
  const fitted = useRef(false);
  const shown = useRef<{ focusKey: string | null; positionKey: string | null; geometryVersion: number } | null>(null);

  useEffect(() => {
    if (!flowReady) {
      return;
    }

    // Not `fitView`: over controlled nodes it waits for a node change that may never come, and it misses hung copies.
    const fit = (duration: number) => {
      const wrapper = document.querySelector<HTMLElement>(".react-flow");
      const nodes = flow.getNodes();
      if (wrapper && nodes.length) void flow.setViewport(fitViewport(nodes, wrapper.clientWidth, wrapper.clientHeight), { duration });
    };
    let closeFrameId: number | null = null;
    if (!fitted.current && nodesInitialized) {
      fitted.current = true;
      // A link to a node that isn't here (stale, deleted) shows the whole canvas too.
      if (focusNodeId === null || !flow.getNode(focusNodeId)) fit(0);
    }
    // A closed drawer gives the canvas back whole: undo the pan that opening it caused, and show every node again.
    if (focusNodeId === null && previousFocusNodeId.current !== UNSET && previousFocusNodeId.current !== null) {
      closeFrameId = window.requestAnimationFrame(() => {
        closeFrameId = null;
        fit(prefersReducedMotion() ? 0 : PAN_DURATION_MS);
      });
    }
    previousFocusNodeId.current = focusNodeId;
    return () => {
      if (closeFrameId != null) window.cancelAnimationFrame(closeFrameId);
    };
  }, [flow, flowReady, nodesInitialized, focusNodeId]);

  useEffect(() => {
    if (!flowReady) {
      return;
    }
    const positionKey = focusNodeId ? focusPositionKey : null;
    const previous = shown.current;
    const changed = previous?.focusKey !== focusNodeId || previous.positionKey !== positionKey
      || previous.geometryVersion !== geometryVersion;
    const nodes = () => {
      const node = focusNodeId ? flow.getNode(focusNodeId) : undefined;
      if (!node) return [];
      const abs = flow.getInternalNode(node.id)?.internals.positionAbsolute;
      return [abs ? { ...node, position: abs, parentId: undefined } : node];
    };
    if (!changed || nodes().some((node) => node.dragging)) {
      return;
    }

    function show() {
      const current = flow.getViewport();
      const next = revealNodes(nodes(), current);
      if (next) {
        const needsPan = Math.abs(next.x - current.x) >= PAN_EPSILON_PX
          || Math.abs(next.y - current.y) >= PAN_EPSILON_PX
          || Math.abs(next.zoom - current.zoom) >= ZOOM_EPSILON;
        if (needsPan) {
          void flow.setViewport(next, { duration: prefersReducedMotion() ? 0 : PAN_DURATION_MS });
        }
        shown.current = { focusKey: focusNodeId, positionKey, geometryVersion };
      }
      return next !== null;
    }

    // Defer layout measurement and viewport panning past the drawer's first paint frame so opening or
    // switching drawers paints immediately without synchronous reflow or pan animation contention.
    let retryFrameId: number | null = null;
    let frameId: number | null = window.requestAnimationFrame(() => {
      frameId = null;
      if (show()) return;
      // The pane mounts with its route; measure again once it has laid out.
      retryFrameId = window.requestAnimationFrame(() => {
        retryFrameId = null;
        show();
      });
    });
    return () => {
      if (frameId != null) window.cancelAnimationFrame(frameId);
      if (retryFrameId != null) window.cancelAnimationFrame(retryFrameId);
    };
  }, [flow, flowReady, nodesInitialized, focusNodeId, focusPositionKey, geometryVersion]);

  function getViewportCenter(): FlowPosition {
    return viewportCenter(flow);
  }

  return { getViewportCenter };
}
