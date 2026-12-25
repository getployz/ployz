import type { Patch } from "@ployz/sdk";
import { dropShipped } from "@ployz/sdk/config";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useMemo } from "react";
import { stageDraftEditServerFn, stageGithubServiceServerFn } from "#/modules/drafts/drafts.functions";
import type { StageAction } from "#/modules/drafts/drafts.server";
import { ranOf } from "./deploy-plan";
import { useLiveCluster, useLiveNamespace } from "./live-cluster-provider";
import { ranStagingQueryOptions, stagingQueryOptions } from "./staging.queries";

/** A new Service as a person picks it from GitHub. */
export type GithubPick = Omit<Parameters<typeof stageGithubServiceServerFn>[0]["data"], "organizationSlug" | "namespace">;

/**
 * What is staged in Cloud's inbox and doesn't run yet, and a way to stage another edit. A staged change every Server
 * already runs, whoever deployed it, is left out here and dropped from the inbox.
 */
export function useStaging(namespace: string) {
  const { organizationSlug } = useLiveCluster();
  const queryClient = useQueryClient();
  const live = useLiveNamespace(namespace).data;
  const options = stagingQueryOptions(organizationSlug, namespace);
  const staging = useQuery(options);
  const { patch, ran } = useMemo(() => {
    const staged: Patch = staging.data?.patch ?? { namespace };
    const ran = live === undefined ? null : ranOf(staged, live);
    return { patch: ran === null ? staged : dropShipped(staged, ran, ran), ran };
  }, [staging.data, live, namespace]);
  const left = useQuery(ranStagingQueryOptions(organizationSlug, namespace, staging.data?.revision ?? 0, ran)).data;
  const { queryKey } = options;
  useEffect(() => {
    if (left !== undefined) queryClient.setQueryData(queryKey, (held) => held !== undefined && held.revision > left.revision ? held : left);
  }, [left, queryClient, queryKey]);
  const stage = useMutation({
    /** Actions, or how to make them from the staging that stands when the edit is sent. */
    mutationFn: async (actions: ReadonlyArray<StageAction> | { fromLatest: (latest: Patch) => ReadonlyArray<StageAction> }) => {
      const sent = "fromLatest" in actions ? actions.fromLatest((await queryClient.fetchQuery({ ...options, staleTime: 0 })).patch) : actions;
      const all = ran === null ? sent : [{ ran: { patch: ran } }, ...sent];
      return stageDraftEditServerFn({ data: { organizationSlug, namespace, actions: JSON.stringify(all) } });
    },
    onSuccess: (saved) => queryClient.setQueryData(queryKey, saved),
  });
  const stageFromGithub = useMutation({
    mutationFn: (pick: GithubPick) => stageGithubServiceServerFn({ data: { organizationSlug, namespace, ...pick } }),
    onSuccess: (saved) => queryClient.setQueryData(queryKey, saved),
  });
  return { staging, patch, sources: staging.data?.sources, stage, stageFromGithub };
}
