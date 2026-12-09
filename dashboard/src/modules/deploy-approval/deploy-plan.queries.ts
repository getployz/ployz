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

export function useDeployPlanAhead(organizationSlug: string, environment: EnvironmentRef, version: string, hasChangesToDeploy: boolean) {
  const scope = useCollectionScope();
  const { data, refetch } = useQuery({
    ...deployPlanQueryOptions(organizationSlug, scope, { environment, services: [] }),
    enabled: hasChangesToDeploy,
    refetchInterval: FRESH_MS,
    refetchOnWindowFocus: "always",
  });
  const misses = (plan: DeployPlan | undefined) => plan !== undefined && (plan.kind !== "plan" || !namesReview(plan.plan.version, version));
  const behind = hasChangesToDeploy && misses(data);
  useEffect(() => {
    if (!behind) return;
    void refetch({ cancelRefetch: false }).then((joined) => misses(joined.data) ? refetch({ cancelRefetch: false }) : undefined);
  }, [behind, version, refetch]);
  useEffect(() => {
    if (!hasChangesToDeploy) return;
    warmCloudClock();
    void import("@ployz/sdk/authority");
  }, [hasChangesToDeploy]);
}

export async function freshPlanAheadOrNull(scope: CollectionScope, organizationSlug: string, command: AdmitDeploy) {
  const { queryClient } = scope;
  const { version } = command;
  const options = deployPlanQueryOptions(organizationSlug, scope, command);
  const state = queryClient.getQueryState(options.queryKey);
  if (version === null || version === undefined || state === undefined) return null;
  const fetching = state.fetchStatus === "fetching";
  if (!fetching && Date.now() - state.dataUpdatedAt >= FRESH_MS) return null;
  const held = fetching ? await queryClient.fetchQuery({ ...options, staleTime: 0 }).catch(() => null) : state.data;
  return held?.kind === "plan" && namesReview(held.plan.version, version) ? held : null;
}
