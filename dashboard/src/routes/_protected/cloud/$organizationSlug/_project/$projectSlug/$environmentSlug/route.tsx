import { createFileRoute, Outlet } from "@tanstack/react-router";
import { requireEnvironmentAndProtection } from "#/modules/policy/protection.route-data";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug",
)({
  loader: async ({ params, context }) => {
    // The route names the Project and the Environment as the Config Store does.
    const store = { project: params.projectSlug, environment: params.environmentSlug };
    const environment = await requireEnvironmentAndProtection(context, params);
    return { environmentId: environment.id, store };
  },
  component: Outlet,
});
