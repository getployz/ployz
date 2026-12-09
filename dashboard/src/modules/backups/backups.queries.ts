/** @data-source remote: the Cluster's bucket and its backups, read from its Servers while a page shows them */
import { useRef } from "react";
import { type QueryClient, queryOptions, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { ConfigCommand, EnvironmentRef, MachineId, RestoreListing, RestoreStaged, Signed } from "@ployz/sdk";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { invalidateViews } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { mountChange } from "#/modules/config-store/store-volumes";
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
  /** The restored Volume's source and the mounts that move to the new Volume on the next deploy. */
  readonly moves: { readonly volume: string; readonly mounts: readonly { readonly service: string; readonly path: string }[] } | null;
};

type BackupRestoreRun = { readonly volumeId: string; readonly environment: EnvironmentRef; readonly terms: RestoreTerms; readonly step: Signed; readonly expiresAt: number };

/**
 * Stages a backup as a new Volume and signs its copy, then leaves the copy running under the restore key, where the
 * new Volume's drawer follows it. One command per restore: a retry of the same choice writes the same id and nonce.
 */
function useBackupRestoreRun(organizationSlug: string) {
  const queryClient = useQueryClient();
  return useMutation({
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
}

type Staged = Pick<RestoreStaged, "namespace" | "source" | "into" | "birth">;

async function signAndRun(queryClient: QueryClient, run: ReturnType<typeof useBackupRestoreRun>, organizationSlug: string, environment: EnvironmentRef,
  volumeId: string, staged: Staged, server: MachineId, origin: string, record: string, backup: Backup, signed: () => Promise<void> = async () => undefined) {
  const approved = await approvedBackupRestore(queryClient, organizationSlug, staged, server,
    { origin, manifest: backup.manifest, record, guid: backup.guid, snappedAt: backup.snappedAt });
  await signed();
  const terms: RestoreTerms = {
    namespace: staged.namespace, machine: server, source: staged.source, sourceBirth: null, into: staged.into, birth: staged.birth,
    point: { guid: backup.guid, takenAtSeconds: Math.floor(backup.snappedAt / 1000) },
  };
  run.mutate({ volumeId, environment, terms, step: approved.approval, expiresAt: approved.expiresAt });
}

/**
 * Stages a backup as a new Volume and signs its copy, then leaves the copy running under the restore key, where the
 * new Volume's drawer follows it. One command per restore: a retry of the same choice writes the same id and nonce.
 */
export function useBackupRestore(organizationSlug: string) {
  const queryClient = useQueryClient();
  const writer = useStoreWriter(organizationSlug);
  const minted = useRef(new Map<string, ConfigCommand>());
  const run = useBackupRestoreRun(organizationSlug);
  return async (restore: BackupRestore) => {
    const key = JSON.stringify([restore.environment, restore.name, restore.origin, restore.backup.manifest]);
    const command = minted.current.get(key) ?? restoreBackupCommand(restore.environment, restore.name, { origin: restore.origin, manifest: restore.backup.manifest, snappedAt: restore.backup.snappedAt });
    minted.current.set(key, command);
    const staged = await writer.commit(command);
    if (staged.written !== "restored") throw new Error("The restore wasn't staged. Try again.");
    const { moves } = restore;
    await signAndRun(queryClient, run, organizationSlug, restore.environment, staged.volume.id, staged, restore.server, restore.origin, restore.record, restore.backup,
      moves === null || moves.mounts.length === 0 ? undefined : () => writer.edit({ environment: restore.environment, changes: moves.mounts.flatMap((mount) => [
        mountChange(mount.service, moves.volume, null), mountChange(mount.service, staged.volume.name, mount.path),
      ]) }).then(() => undefined));
    minted.current.delete(key);
    return staged.volume;
  };
}

/** A staged backup restore's copy again, from its Store record and the bucket's listing: after a reload or a failed copy. */
export function useBackupRestoreRetry(organizationSlug: string, environment: EnvironmentRef) {
  const queryClient = useQueryClient();
  const overview = useQuery(backupsQuery(organizationSlug));
  const run = useBackupRestoreRun(organizationSlug);
  return (volumeId: string, restore: RestoreListing, namespace: string | null) => {
    const read = overview.data;
    const { backup, source, into, birth } = restore;
    if (read?.state !== "ready" || backup === undefined || source === undefined || into === undefined || birth === undefined || namespace === null) return null;
    const listed = read.volumes.find((volume) => volume.origin === backup.origin)?.backups.find((candidate) => candidate.manifest === backup.manifest);
    if (listed === undefined) return null;
    return (server: MachineId) => signAndRun(queryClient, run, organizationSlug, environment, volumeId, { namespace, source, into, birth }, server, backup.origin, read.bucket.record, listed);
  };
}
