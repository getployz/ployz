import { createFileRoute, Outlet } from "@tanstack/react-router";
import { requireEnvironmentPlace } from "#/modules/live-cluster/live-cluster.route-data";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug",
)({
  // An Environment is its Namespace: nothing is stored, so there is nothing to load.
  loader: ({ params, location }) => requireEnvironmentPlace(params, location),
  component: Outlet,
});
