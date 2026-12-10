import { memo } from "react";
import { BaseEdge, EdgeLabelRenderer, useInternalNode, type EdgeProps, type InternalNode } from "@xyflow/react";
import { elbowPoints, midpoint, svgPath, type Box } from "#/modules/canvas/elbow-edges";
import { SERVICE_EDGE_SHOWN_COLOR } from "./nodes";
import type { ServiceEdge as ServiceEdgeType } from "./types";

const SHOWN_STYLE = { stroke: SERVICE_EDGE_SHOWN_COLOR };

const boxOf = (node: InternalNode): Box => ({
  x: node.internals.positionAbsolute.x,
  y: node.internals.positionAbsolute.y,
  width: node.measured.width ?? node.width ?? 0,
  height: node.measured.height ?? node.height ?? 0,
});

export const ServiceEdge = memo(function ServiceEdge({ id, source, target, data, style, markerEnd }: EdgeProps<ServiceEdgeType>) {
  const sourceNode = useInternalNode(source);
  const targetNode = useInternalNode(target);
  if (!sourceNode || !targetNode) return null;
  const points = elbowPoints(boxOf(sourceNode), boxOf(targetNode));
  const shown = data?.shown === true;
  const labelAt = shown && data ? midpoint(points) : null;
  return (
    <>
      <BaseEdge id={id} path={svgPath(points)} markerEnd={markerEnd} style={shown ? (style ? { ...style, stroke: SERVICE_EDGE_SHOWN_COLOR } : SHOWN_STYLE) : style} />
      {labelAt !== null && data ? (
        <EdgeLabelRenderer>
          <div className="pointer-events-none absolute z-10" style={{ transform: `translate(-50%, -50%) translate(${labelAt.x}px, ${labelAt.y}px)` }}>
            <div role="tooltip" className="max-w-xs rounded-md bg-foreground px-3 py-1.5 text-xs text-background">
              {data.keys.length === 1 ? (
                <p>{data.reader} references <span className="font-mono">{data.read}.{data.keys[0]}</span></p>
              ) : (
                <>
                  <p>{data.reader} references</p>
                  <ul>
                    {data.keys.map((key) => <li key={key} className="font-mono">{data.read}.{key}</li>)}
                  </ul>
                </>
              )}
            </div>
          </div>
        </EdgeLabelRenderer>
      ) : null}
    </>
  );
});
