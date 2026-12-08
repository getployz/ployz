/** @data-source remote: the Cluster's bucket and its backups, read from its Servers while a page shows them */
import { useRef } from "react";
import { queryOptions, useMutation, useQueryClient } from "@tanstack/react-query";
import type { ConfigCommand, EnvironmentRef, MachineId, Signed } from "@ployz/sdk";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { invalidateViews } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { approvedBackupRestore, restoreBackupCommand, type RestoreTerms } from "#/modules/volumes/restore";
import { runRestoreServerFn } from "#/modules/volumes/volumes.functions";
import type { Backup } from "./backups";
import { readBackupsServerFn, readBucketTermsServerFn, readVolumeBackupsServerFn, setBackupBucketServerFn } from "./backups.functions";
import { approvedBucket, type BucketInput } from "./bucket-approval";

export const backupsKey = (organizationSlug: string) => ["backups", organizationSlug] as const;

export const backupsQuery = (organizationSlug: string) => queryOptions({
  queryKey: [...backupsKey(organizationSlug), "overview"] as const,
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

export type BackupRestore = {
  readonly environment: EnvironmentRef;
  readonly origin: string;
  readonly record: string;
  readonly backup: Backup;
  readonly server: MachineId;
  readonly name: string;
};

type BackupRestoreRun = { readonly volumeId: string; readonly environment: EnvironmentRef; readonly terms: RestoreTerms; readonly step: Signed; readonly expiresAt: number };

/**
 * Stages a backup as a new Volume and signs its copy, then leaves the copy running under the restore key, where the
 * new Volume's drawer follows it. One command per restore: a retry of the same choice writes the same id and nonce.
 */
export function useBackupRestore(organizationSlug: string) {
  const queryClient = useQueryClient();
  const writer = useStoreWriter(organizationSlug);
  const minted = useRef(new Map<string, ConfigCommand>());
  const run = useMutation({
    mutationKey: ["volume-restore", organizationSlug],
    mutationFn: async ({ volumeId, environment, terms, step }: BackupRestoreRun) => {
      for (;;) {
        const { copy } = await runRestoreServerFn({ data: { organizationSlug, environment, volumeId, server: terms.machine, guid: terms.point.guid, approval: JSON.stringify(step) } });
        if (copy === "landed") return;
      }
    },
    onSettled: (_, __, { environment }) => Promise.all([
      queryClient.invalidateQueries({ queryKey: backupsKey(organizationSlug) }),
      invalidateViews(queryClient, organizationSlug, new Set([environmentKey(environment)])),
    ]),
  });
  return async (restore: BackupRestore) => {
    const key = JSON.stringify([restore.environment, restore.name, restore.origin, restore.backup.manifest]);
    const command = minted.current.get(key) ?? restoreBackupCommand(restore.environment, restore.name, { origin: restore.origin, manifest: restore.backup.manifest, snappedAt: restore.backup.snappedAt });
    minted.current.set(key, command);
    const staged = await writer.commit(command);
    if (staged.written !== "restored") throw new Error("The restore wasn't staged. Try again.");
    const approved = await approvedBackupRestore(queryClient, organizationSlug, staged, restore.server,
      { origin: restore.origin, manifest: restore.backup.manifest, record: restore.record, guid: restore.backup.guid, snappedAt: restore.backup.snappedAt });
    minted.current.delete(key);
    const terms: RestoreTerms = {
      namespace: staged.namespace, machine: restore.server, source: staged.source, sourceBirth: null, into: staged.into, birth: staged.birth,
      point: { guid: restore.backup.guid, takenAtSeconds: Math.floor(restore.backup.snappedAt / 1000) },
    };
    run.mutate({ volumeId: staged.volume.id, environment: restore.environment, terms, step: approved.approval, expiresAt: approved.expiresAt });
    return staged.volume;
  };
}
