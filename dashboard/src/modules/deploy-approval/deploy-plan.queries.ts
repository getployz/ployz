/** @data-source remote: a Deploy's plan with what its Servers trust, read ahead while an Environment holds changes to deploy; reread as its review moves, on focus and every 30s, and used at Deploy only while fresh and planning the review the person acts on */
import { queryOptions, useQuery } from "@tanstack/react-query";
import { useEffect } from "react";
import type { EnvironmentRef } from "@ployz/sdk";
import type { CollectionScope } from "#/collections/scope";
import { useCollectionScope } from "#/collections/use-collection-scope";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { warmCloudClock } from "#/modules/passkeys/browser-session";
import { namesReview, pickedAt } from "./deploy-tap";
import { prepareDeployTapServerFn } from "./deploy-tap.functions";
import type { DeployPlan } from "./deploy-tap.server";

const FRESH_MS = 30_000;

type Planned = Pick<AdmitDeploy, "environment" | "services" | "at">;

export const readDeployPlan = (organizationSlug: string, command: Planned): Promise<DeployPlan> => prepareDeployTapServerFn({
  data: { organizationSlug, environment: command.environment, services: [...command.services ?? []], rule: true, ...pickedAt(command) },
});

export function deployPlanQueryOptions(organizationSlug: string, scope: CollectionScope, command: Planned) {
  return queryOptions({
    queryKey: ["deploy-plan", organizationSlug, scope.sessionId, scope.userId, environmentKey(command.environment), [...command.services ?? []], pickedAt(command).at ?? null] as const,
    queryFn: () => readDeployPlan(organizationSlug, command),
    staleTime: FRESH_MS,
    retry: false,
  });
}

/**
 * Reads the plan a Deploy of all of `environment` signs before the person presses Deploy, while `holds` says it has
 * changes to deploy, and warms what signing it needs.
 */
export function useDeployPlanAhead(organizationSlug: string, environment: EnvironmentRef, version: string, holds: boolean) {
  const scope = useCollectionScope();
  const { data, refetch } = useQuery({
    ...deployPlanQueryOptions(organizationSlug, scope, { environment, services: [] }),
    enabled: holds,
    refetchInterval: FRESH_MS,
    refetchOnWindowFocus: "always",
  });
  const behind = holds && data !== undefined && (data.kind !== "plan" || !namesReview(data.plan.version, version));
  useEffect(() => {
    if (behind) void refetch();
  }, [behind, version, refetch]);
  useEffect(() => {
    if (!holds) return;
    warmCloudClock();
    void import("@ployz/sdk/authority");
  }, [holds]);
}

/**
 * The plan for `command` read ahead, awaited while that read is still on its way, when it is fresh and plans the review
 * `command` names; null otherwise.
 */
export async function deployPlanAhead(scope: CollectionScope, organizationSlug: string, command: AdmitDeploy) {
  const { queryClient } = scope;
  const { version } = command;
  const options = deployPlanQueryOptions(organizationSlug, scope, command);
  const state = queryClient.getQueryState(options.queryKey);
  if (version === null || version === undefined || state === undefined) return null;
  if (state.fetchStatus !== "fetching" && Date.now() - state.dataUpdatedAt >= FRESH_MS) return null;
  const held = await queryClient.fetchQuery(options).catch(() => null);
  return held?.kind === "plan" && namesReview(held.plan.version, version) ? held : null;
}
