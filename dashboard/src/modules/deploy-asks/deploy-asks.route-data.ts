import { redirect } from "@tanstack/react-router";
import type { RouteDataContext } from "#/collections/route-data";
import { DEPLOYMENT_ROUTE_TO, ENVIRONMENT_INDEX_ROUTE_TO } from "#/lib/environment-routes";
import { askDestinationOptions } from "./deploy-asks.queries";

export async function redirectDeployAsk(context: RouteDataContext, organizationSlug: string, id: string) {
  const ask = await context.queryClient.ensureQueryData(askDestinationOptions(organizationSlug, id));
  if (ask === null || ask.kind === "gone") return;
  const environment = { organizationSlug, projectSlug: ask.project, environmentSlug: ask.environment };
  if (ask.kind === "deployment") throw redirect({ to: DEPLOYMENT_ROUTE_TO, params: { ...environment, deploymentId: ask.deploymentId }, replace: true });
  throw redirect({ to: ENVIRONMENT_INDEX_ROUTE_TO, params: environment, search: ask.waiting ? { details: true } : {}, replace: true });
}
