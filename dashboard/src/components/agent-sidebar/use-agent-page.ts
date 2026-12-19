import { useMemo } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useMatch, useParams } from "@tanstack/react-router";
import type { DashboardScope } from "#/components/shell/dashboard-navigation-model";
import { useDashboardSection } from "#/components/shell/use-dashboard-section";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import type { PageContext } from "#/modules/agent/page-context";
import type { LiveNamespace } from "#/modules/live-cluster/live-cluster";

/**
 * Where the member is, for the agent. The Service is named the way tools take it, read from what this browser last read
 * of the Environment's Servers; until that arrives the page names no Service.
 */
export function useAgentPage(scope: DashboardScope): PageContext {
  const page = useDashboardSection();
  const queryClient = useQueryClient();
  const { serviceId, serverId } = useParams({ strict: false });
  const [project, environment] = scope.kind === "environment" ? [scope.projectSlug, scope.environmentSlug] : [];
  const loaded = useMatch({ from: ENVIRONMENT_ROUTE_FROM, shouldThrow: false })?.loaderData;
  const environment_id = environment === undefined ? undefined : loaded?.environmentId;
  const reads = loaded === undefined ? [] : queryClient.getQueriesData<LiveNamespace>({ queryKey: ["live-namespace", loaded.namespace] });
  const service = reads.flatMap(([, read]) => read?.services ?? []).find((candidate) => candidate.id === serviceId)?.name;
  return useMemo(() => ({ page, project, environment, environment_id, service, server: serverId }),
    [page, project, environment, environment_id, service, serverId]);
}
