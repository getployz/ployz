import type { environmentCanvasGroup, environmentCanvasNodePosition } from "./tables";
import { canvasPositionKey } from "./canvas-positions";
import { defineOrgCollection } from "#/collections/change-log/declare";

export type CanvasPositionRow = typeof environmentCanvasNodePosition.$inferSelect;
export type CanvasGroupRow = typeof environmentCanvasGroup.$inferSelect;

/** Where each Environment node sits on the canvas. */
export const canvasPositions = defineOrgCollection({
  name: "environment_canvas_node_position",
  sources: ["environment_canvas_node_position"],
  key: (row: CanvasPositionRow) => canvasPositionKey(row),
});

/** Group frames organizing nodes on each Environment's canvas. */
export const canvasGroups = defineOrgCollection({
  name: "environment_canvas_group",
  sources: ["environment_canvas_group"],
  key: (row: CanvasGroupRow) => row.id,
});
