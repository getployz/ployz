/** @data-source remote: the Cluster's buckets, the backups in them and which Volumes they back up, read from its Servers while a page shows them */
import { queryOptions, useMutation, useQueryClient } from "@tanstack/react-query";
import type { BackupEdit } from "@ployz/sdk";
import { approvedBucket, approvedChange, type BucketInput } from "./backup-approval";
import type { BackupTerms } from "./backups";
import { changeBackupsServerFn, readBackupsServerFn, readBackupTermsServerFn, setBackupBucketServerFn } from "./backups.functions";

const backupsKey = (organizationSlug: string) => ["backups", organizationSlug] as const;

export const backupsQuery = (organizationSlug: string) => queryOptions({
  queryKey: [...backupsKey(organizationSlug), "overview"] as const,
  queryFn: () => readBackupsServerFn({ data: { organizationSlug } }),
  staleTime: 30_000,
});

export const backupTermsQuery = (organizationSlug: string) => queryOptions({
  queryKey: [...backupsKey(organizationSlug), "terms"] as const,
  queryFn: () => readBackupTermsServerFn({ data: { organizationSlug } }),
  staleTime: 30_000,
});

function useSigned<Input>(organizationSlug: string, send: (terms: BackupTerms, input: Input) => Promise<void>) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (input: Input) => {
      await send(await queryClient.fetchQuery(backupTermsQuery(organizationSlug)), input);
    },
    gcTime: 0,
    onError: () => void queryClient.invalidateQueries({ queryKey: backupsKey(organizationSlug) }),
  });
}

export function useSetBucket(organizationSlug: string) {
  const queryClient = useQueryClient();
  return useSigned(organizationSlug, async (terms, input: BucketInput) => {
    await setBackupBucketServerFn({ data: { organizationSlug, approval: await approvedBucket(terms, input) } });
    await queryClient.invalidateQueries({ queryKey: backupsKey(organizationSlug) });
  });
}

export function useChangeBackups(organizationSlug: string) {
  const queryClient = useQueryClient();
  return useSigned(organizationSlug, async (terms, edit: BackupEdit) => {
    const changed = await changeBackupsServerFn({ data: { organizationSlug, approval: await approvedChange(terms, edit) } });
    queryClient.setQueryData(backupTermsQuery(organizationSlug).queryKey, changed);
    await queryClient.invalidateQueries({ queryKey: backupsQuery(organizationSlug).queryKey });
  });
}
