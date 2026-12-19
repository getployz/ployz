import { createFileRoute, Outlet } from "@tanstack/react-router";
import { environmentId, namespaceForPlace } from "@ployz/sdk/config";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug",
)({
  // An Environment is its Namespace: nothing is stored, so there is nothing to load.
  loader: ({ params }) => {
    const namespace = namespaceForPlace(params.projectSlug, params.environmentSlug);
    return { namespace, environmentId: environmentId(namespace) };
  },
  component: Outlet,
});
