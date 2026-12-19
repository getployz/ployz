import { createFileRoute, redirect } from "@tanstack/react-router";
import { ENVIRONMENT_INDEX_ROUTE_TO } from "#/lib/environment-routes";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/",
)({
  // A typed or bookmarked Project URL opens its production Environment, the one `ployz` places by default.
  beforeLoad: ({ params }) => {
    throw redirect({ to: ENVIRONMENT_INDEX_ROUTE_TO, params: { ...params, environmentSlug: "production" }, replace: true });
  },
});
