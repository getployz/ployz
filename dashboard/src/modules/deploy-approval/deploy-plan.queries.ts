/** @data-source remote: a Deploy's plan with what its Servers trust, warmed on user intent (hover/focus of Deploy or opening the Changes Review) while an Environment holds changes to deploy, and used at Deploy only while fresh and planning the review the person acts on */
import { queryOptions } from "@tanstack/react-query";
import { useCallback } from "react";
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

export const deployPlansOf = (organizationSlug: string) => ["deploy-plan", organizationSlug] as const;

export function deployPlanQueryOptions(organizationSlug: string, scope: CollectionScope, command: Planned) {
  return queryOptions({
    queryKey: [...deployPlansOf(organizationSlug), scope.sessionId, scope.userId, environmentKey(command.environment), [...command.services ?? []], pickedAt(command).at ?? null] as const,
    queryFn: () => readDeployPlan(organizationSlug, command),
    staleTime: FRESH_MS,
    retry: false,
  });
}

export function useDeployPlanAhead(organizationSlug: string, environment: EnvironmentRef, version: string, hasChangesToDeploy: boolean): () => void {
  const scope = useCollectionScope();
  return useCallback(() => {
    if (!hasChangesToDeploy) return;
    warmCloudClock();
    void import("@ployz/sdk/authority");
    const options = deployPlanQueryOptions(organizationSlug, scope, { environment, services: [] });
    const state = scope.queryClient.getQueryState(options.queryKey);
    const fetching = state?.fetchStatus === "fetching";
    const fresh = state !== undefined && !fetching
      && Date.now() - state.dataUpdatedAt < FRESH_MS
      && state.data?.kind === "plan" && namesReview(state.data.plan.version, version);
    if (fresh || fetching) return;
    void scope.queryClient.prefetchQuery({ ...options, staleTime: 0 });
  }, [organizationSlug, scope, environment, version, hasChangesToDeploy]);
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
