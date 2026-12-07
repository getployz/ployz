export const SERVICE_NODE_WIDTH = 288;
export const SERVICE_NODE_HEIGHT = 144;
/** How much each Volume tray under a Service adds to its node. */
export const VOLUME_TRAY_HEIGHT = 40;
export const GROUP_PAD_X = 24;
export const GROUP_PAD_TOP = 56;
export const GROUP_PAD_BOTTOM = 24;
export const GROUP_COLLAPSED_HEIGHT = 168;
export const GROUP_EMPTY_WIDTH = 336;
export const GROUP_EMPTY_HEIGHT = 192;
export const CANVAS_MIN_ZOOM = 0.4;
export const CANVAS_MAX_ZOOM = 1.35;
export const SERVICE_NODE_SIZE = {
  width: SERVICE_NODE_WIDTH,
  height: SERVICE_NODE_HEIGHT,
};
export const SNAP_GRID: [number, number] = [24, 24];

/** Fitting the canvas keeps nodes clear of the controls over it: Create and Branch above, the bottom bar below. */
export const CANVAS_FIT_VIEW = { padding: { top: "72px", bottom: "96px", x: "48px" } } as const;
