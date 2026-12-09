/** @data-source remote: the Cluster's bucket and its backups, read from its Servers while a page shows them */
import { queryOptions } from "@tanstack/react-query";
import type { EnvironmentRef } from "@ployz/sdk";
import { readBackupsServerFn, readBucketTermsServerFn, readVolumeBackupsServerFn } from "./backups.functions";

export const backupsQuery = (organizationSlug: string) => queryOptions({
  queryKey: ["backups", organizationSlug] as const,
  queryFn: () => readBackupsServerFn({ data: { organizationSlug } }),
  staleTime: 30_000,
});

export const volumeBackupsQuery = (organizationSlug: string, environment: EnvironmentRef, volumeId: string) => queryOptions({
  queryKey: ["backups", organizationSlug, "volume", volumeId] as const,
  queryFn: () => readVolumeBackupsServerFn({ data: { organizationSlug, environment, volumeId } }),
  staleTime: 30_000,
});

export const bucketTermsQuery = (organizationSlug: string) => queryOptions({
  queryKey: ["backups", organizationSlug, "terms"] as const,
  queryFn: () => readBucketTermsServerFn({ data: { organizationSlug } }),
  staleTime: 0,
});
