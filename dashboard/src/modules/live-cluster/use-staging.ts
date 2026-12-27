import type { Patch } from "@ployz/sdk";
import { dropShipped } from "@ployz/sdk/config";
import { type QueryClient, useIsMutating, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useMemo } from "react";
import { stageDraftEditServerFn, stageGithubServiceServerFn } from "#/modules/drafts/drafts.functions";
import type { StageAction, Staging } from "#/modules/drafts/drafts.server";
import { ranOf } from "./deploy-plan";
import { type FirstBuilds, lessBuilding } from "./environment-model";
import { useLiveCluster, useLiveNamespace } from "./live-cluster-provider";
import { firstBuildsQueryOptions, ranStagingQueryOptions, stagingQueryOptions } from "./staging.queries";

/** A new Service as a person picks it from GitHub. */
export type GithubPick = Omit<Parameters<typeof stageGithubServiceServerFn>[0]["data"], "organizationSlug" | "namespace">;

const NO_BUILDS: FirstBuilds = {};

export const stagingKey = (namespace: string) => ["stage", namespace] as const;
export const deployKey = (namespace: string) => ["deploy", namespace] as const;

/** Whether a Deploy is being signed that Cloud doesn't hold yet: a value set back now would leave staging and still go live. */
export const useSigning = (namespace: string) => useIsMutating({ mutationKey: deployKey(namespace) }) > 0;

/** Show the staging an edit `saved`, and read the Servers again, so the next Deploy is signed over what the last one landed. */
export function showSaved(client: QueryClient, organizationSlug: string, saved: Staging) {
  client.setQueryData(stagingQueryOptions(organizationSlug, saved.namespace).queryKey, saved);
  void client.invalidateQueries({ queryKey: ["live-namespace", saved.namespace] });
}

const lessRan = (staged: Patch, ran: Patch | null) => ran === null ? staged : dropShipped(staged, ran, ran);

/**
 * What is staged in Cloud's inbox and doesn't run yet, and a way to stage another edit. A staged change every Server
 * already runs, whoever deployed it, is left out here and dropped from the inbox. `toDeploy` also leaves out a Service
 * whose first build a person already signed for, while it runs.
 */
export function useStaging(namespace: string) {
  const { organizationSlug } = useLiveCluster();
  const queryClient = useQueryClient();
  const live = useLiveNamespace(namespace).data;
  const options = stagingQueryOptions(organizationSlug, namespace);
  const staging = useQuery(options);
  const { patch, ran } = useMemo(() => {
    const staged: Patch = staging.data?.patch ?? { namespace };
    const ran = live === undefined ? null : ranOf(staged, live, staging.data?.landing);
    return { patch: lessRan(staged, ran), ran };
  }, [staging.data, live, namespace]);
  useQuery(ranStagingQueryOptions(organizationSlug, namespace, staging.data?.revision ?? 0, ran));
  const sources = staging.data?.sources;
  const builds = useQuery(firstBuildsQueryOptions(organizationSlug, namespace, Object.keys(sources ?? {}).length > 0)).data ?? NO_BUILDS;
  const toDeploy = useMemo(() => lessBuilding(patch, builds), [patch, builds]);
  const onSuccess = (saved: Staging) => showSaved(queryClient, organizationSlug, saved);
  const stage = useMutation({
    mutationKey: stagingKey(namespace),
    /** Actions, or how to make them from the staging that stands when the edit is sent. */
    mutationFn: async (actions: ReadonlyArray<StageAction> | { fromLatest: (latest: Patch) => ReadonlyArray<StageAction> }) => {
      const sent = "fromLatest" in actions ? actions.fromLatest(lessRan((await queryClient.fetchQuery({ ...options, staleTime: 0 })).patch, ran)) : actions;
      const all = ran === null ? sent : [{ ran: { patch: ran } }, ...sent];
      return stageDraftEditServerFn({ data: { organizationSlug, namespace, actions: JSON.stringify(all) } });
    },
    onSuccess,
  });
  const stageFromGithub = useMutation({
    mutationFn: (pick: GithubPick) => stageGithubServiceServerFn({ data: { organizationSlug, namespace, ...pick } }),
    onSuccess,
  });
  return { staging, patch, toDeploy, sources, builds, problem: staging.data?.problem ?? null, stage, stageFromGithub };
}
