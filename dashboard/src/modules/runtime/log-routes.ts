import type { RegisteredRouter } from "@tanstack/react-router";

type RoutePath = RegisteredRouter["routeTree"]["types"]["fileRouteTypes"]["to"];

/** The routes the log viewer calls, checked against the route tree: naming one nobody serves fails the typecheck. */
export const LOG_ROUTES = {
  lines: "/api/runtime/logs",
  historyStatus: "/api/runtime/log-history-status",
  historyServices: "/api/runtime/log-history-services",
} as const satisfies Record<string, RoutePath>;
