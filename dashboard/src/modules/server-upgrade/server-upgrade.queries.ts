/** @data-source remote: each Server's latest Upgrade attempt and when the latest success ended, latest-ofs over history computed on the server; the change stream refetches it when an attempt changes. the Release Channel pointers are read in one call and cached five minutes here and in Cloud: releases are rare */
import { type QueryClient, queryOptions, useSuspenseQuery } from "@tanstack/react-query";
import { listChannelReleasesServerFn, listLatestServerUpgradesServerFn } from "./server-upgrade.functions";
import { defineChange } from "#/collections/change-log/declare";

/** Each Server's latest attempts; the change stream's `server_upgrade` invalidates this root. */
export const serverUpgradeKeys = { all: ["server-upgrade"] as const };

export const serverUpgradeChange = defineChange({
  name: "server_upgrade",
  sources: ["server_upgrade_attempt"],
  invalidate: (_slug, scope) => void scope.queryClient.invalidateQueries({ queryKey: serverUpgradeKeys.all }),
});
/** Refetch every Server's latest attempt now, as an Upgrade that just recorded its attempts does. */
export const refreshServerUpgrades = (queryClient: QueryClient) => queryClient.invalidateQueries({ queryKey: serverUpgradeKeys.all });

/** The Release Channel pointers: their own root, so an attempt changing doesn't refetch them. */
const channelReleaseKeys = { all: ["channel-release"] as const };

/** Each Server's latest Upgrade attempt, keyed by Machine ID. The change stream refetches it when an attempt changes. */
export function latestServerUpgradesQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: [...serverUpgradeKeys.all, organizationSlug, "latest"] as const,
    queryFn: () => listLatestServerUpgradesServerFn({ data: { organizationSlug } }),
    staleTime: 60_000,
  });
}

/** Every release the upgrade lines read: each channel's newest per release line, and the newest of all. Cloud caches the pointers for a few minutes too. */
export function channelReleasesQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: [...channelReleaseKeys.all, organizationSlug] as const,
    queryFn: () => listChannelReleasesServerFn({ data: { organizationSlug } }),
    staleTime: 5 * 60_000,
  });
}

/** Every Server's latest attempt. The page's loader prefetches it. */
export function useServerUpgrades(organizationSlug: string) {
  return useSuspenseQuery(latestServerUpgradesQueryOptions(organizationSlug)).data;
}

/** Every release the upgrade lines read. The page's loader prefetches it, so the upgrade line is there in the first paint. */
export function useChannelReleases(organizationSlug: string) {
  return useSuspenseQuery(channelReleasesQueryOptions(organizationSlug)).data;
}
