/** @data-source remote: the Cluster's bucket and its backups, read from its Servers while a page shows them */
import { queryOptions, useMutation, useQueryClient } from "@tanstack/react-query";
import { readBackupsServerFn, readBucketTermsServerFn, setBackupBucketServerFn } from "./backups.functions";
import { approvedBucket, type BucketInput } from "./bucket-approval";

export const backupsKey = (organizationSlug: string) => ["backups", organizationSlug] as const;

export const backupsQuery = (organizationSlug: string) => queryOptions({
  queryKey: [...backupsKey(organizationSlug), "overview"] as const,
  queryFn: () => readBackupsServerFn({ data: { organizationSlug } }),
  staleTime: 30_000,
});

export const bucketTermsQuery = (organizationSlug: string) => queryOptions({
  queryKey: ["backups", organizationSlug, "terms"] as const,
  queryFn: () => readBucketTermsServerFn({ data: { organizationSlug } }),
  staleTime: 0,
});

export function useAddBucket(organizationSlug: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (input: BucketInput) => {
      const terms = await queryClient.fetchQuery(bucketTermsQuery(organizationSlug));
      const approval = await approvedBucket(terms, input);
      return setBackupBucketServerFn({ data: { organizationSlug, approval } });
    },
    onSuccess: () => queryClient.invalidateQueries({ queryKey: backupsKey(organizationSlug) }),
  });
}
