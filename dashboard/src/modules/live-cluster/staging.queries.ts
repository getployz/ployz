/** @data-source remote: an Environment's staged changes in Cloud's draft_patch inbox, the ones `ployz diff` reads; streamed by the canvas loader, stale after 5 seconds and polled every 10 because the CLI and agents stage there too, and replaced by each edit's saved answer; and the digest each staged tag names now, read from its registry when a person reaches for Deploy and used for 10 seconds; and how the first build of each Service staged from GitHub goes, polled every 5 seconds while one is staged */
import type { Patch } from "@ployz/sdk";
import { queryOptions } from "@tanstack/react-query";
import { dropRanStagingServerFn, environmentStagingServerFn, firstBuildsServerFn, pinTagsServerFn } from "./live-cluster.functions";

export function stagingQueryOptions(organizationSlug: string, namespace: string) {
  return queryOptions({
    queryKey: ["staging", organizationSlug, namespace] as const,
    queryFn: () => environmentStagingServerFn({ data: { organizationSlug, namespace } }),
    staleTime: 5_000,
    refetchInterval: 10_000,
  });
}

/**
 * Cloud takes `ran` out of staging `revision`, asked again while a deploy still runs, which may yet undo it. Each answer
 * is saved as the staging here, once: saved from an effect, it drew the page again without end.
 */
export function ranStagingQueryOptions(organizationSlug: string, namespace: string, revision: number, ran: Patch | null) {
  return queryOptions({
    queryKey: ["staging-ran", organizationSlug, namespace, revision, ran] as const,
    queryFn: async ({ client }) => {
      const left = await dropRanStagingServerFn({ data: { organizationSlug, namespace } });
      client.setQueryData(stagingQueryOptions(organizationSlug, namespace).queryKey, (held) => held !== undefined && held.revision > left.revision ? held : left);
      return left;
    },
    enabled: ran !== null,
    staleTime: 0,
    retry: false,
    refetchInterval: 10_000,
  });
}

/** How the first builds of the Environment's Services staged from GitHub go. `any` says whether there are any. */
export function firstBuildsQueryOptions(organizationSlug: string, namespace: string, any: boolean) {
  return queryOptions({
    queryKey: ["first-builds", organizationSlug, namespace] as const,
    queryFn: () => firstBuildsServerFn({ data: { organizationSlug, namespace } }),
    enabled: any,
    staleTime: 0,
    refetchInterval: 5_000,
  });
}

export function tagPinsQueryOptions(organizationSlug: string, tags: ReadonlyArray<string>) {
  return queryOptions({
    queryKey: ["tag-pins", organizationSlug, tags] as const,
    queryFn: () => tags.length === 0 ? [] : pinTagsServerFn({ data: { organizationSlug, tags: [...tags] } }),
    staleTime: 10_000,
  });
}
