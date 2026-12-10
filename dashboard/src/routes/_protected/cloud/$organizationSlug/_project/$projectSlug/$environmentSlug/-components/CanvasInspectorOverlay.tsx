import {
  Suspense, useEffect, useMemo, useRef, useState,
  type ReactNode,
} from "react";
import { useHydrated, useNavigate, useParams } from "@tanstack/react-router";
import { cn } from "#/lib/utils";
import { leaveFieldOnEscape } from "#/lib/escape-field";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { CanvasInspectorPending } from "./CanvasInspectorRouteStates";
import { InspectorPresentation, inspectorExit } from "./CanvasInspectorHeader";
import { useCanvasInspectorSelection } from "./useCanvasInspectorSelection";

export function CanvasInspectorOverlay({
  children,
  canvas,
  selection: explicitSelection,
}: {
  children: ReactNode;
  canvas: ReactNode;
  selection?: { key: string; nodeId: string } | null;
}) {
  const navigate = useNavigate();
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const routeSelection = useCanvasInspectorSelection();
  const selection = explicitSelection !== undefined
    ? explicitSelection
    : routeSelection.selectedNodeId
      ? {
        key: `${params.organizationSlug}/${params.projectSlug}/${params.environmentSlug}/${routeSelection.selectedServiceId ? "service" : "resource"}/${routeSelection.selectedNodeId}`,
        nodeId: routeSelection.selectedNodeId,
      }
      : null;
  const workspaceRef = useRef<HTMLDivElement>(null);
  const inspectorRef = useRef<HTMLElement>(null);
  const previousNode = useRef<string | null>(null);
  const selectionKey = selection?.key ?? null;
  const [fullscreenKey, setFullscreenKey] = useState<string | null>(null);
  const isHydrated = useHydrated();
  const takeover = selectionKey !== null && fullscreenKey === selectionKey;

  useEffect(() => {
    if (fullscreenKey !== null && fullscreenKey !== selectionKey) {
      setFullscreenKey(null);
    }
  }, [fullscreenKey, selectionKey]);

  const presentation = useMemo(() => ({
    takeover,
    toggleFullscreen: () => setFullscreenKey((current) => current === selectionKey ? null : selectionKey),
  }), [takeover, selectionKey]);

  useEffect(() => {
    const workspace = workspaceRef.current;
    if (selectionKey) {
      previousNode.current = selection?.nodeId ?? null;
      const inspector = inspectorRef.current;
      const exit = [...(inspector?.querySelectorAll<HTMLElement>("[data-canvas-inspector-exit]") ?? [])]
        .find((element) => element.getBoundingClientRect().width > 0);
      // The ring only for keyboard users: opened by pointer or by a link, focus lands quietly.
      const keyboard = document.activeElement?.matches(":focus-visible") ?? false;
      (exit ?? inspector)?.focus({ preventScroll: true, focusVisible: keyboard });
    } else if (previousNode.current && workspace) {
      const nodeId = previousNode.current;
      // Both canvas links and the mobile list expose the same stable node identity.
      const node = [...workspace.querySelectorAll<HTMLElement>("[data-canvas-node]")]
        .find((element) => element.dataset["canvasNode"] === nodeId && element.getBoundingClientRect().width > 0);
      (node ?? workspace).focus({ preventScroll: true });
      previousNode.current = null;
    }
  }, [selectionKey, selection?.nodeId]);

  function closeInspector() {
    void navigate(inspectorExit(params));
  }

  return (
    <div
      ref={workspaceRef}
      role="region"
      aria-label="Canvas"
      tabIndex={-1}
      className="environment-canvas-scene"
    >
      {canvas}
      {selection ? <>
        <button
          className="canvas-inspector-shade"
          type="button"
          tabIndex={-1}
          aria-label="Close inspector and return to Canvas"
          onClick={closeInspector}
        />
        <section
          ref={inspectorRef}
          aria-label="Resource inspector"
          tabIndex={-1}
          data-canvas-inspector-pane
          data-takeover={takeover}
          className={cn("canvas-inspector-pane", isHydrated && "canvas-inspector-enter")}
          onKeyDown={(event) => {
            if (event.key !== "Escape" || event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
            if (!(event.target instanceof Node) || !event.currentTarget.contains(event.target)) return;
            if (leaveFieldOnEscape(event, event.currentTarget)) return;
            event.preventDefault();
            event.stopPropagation();
            closeInspector();
          }}
        >
          <InspectorPresentation value={presentation}>
            <Suspense fallback={<CanvasInspectorPending />}>{children}</Suspense>
          </InspectorPresentation>
        </section>
      </> : null}
    </div>
  );
}
