/** @data-source remote: the Cluster's bucket and its backups, read from its Servers while a page shows them */
import { useRef } from "react";
import { type QueryClient, queryOptions, skipToken, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useCollectionScope } from "#/collections/use-collection-scope";
import type { ConfigCommand, EnvironmentRef, MachineId, RestoreListing, RestoreStaged, Signed } from "@ployz/sdk";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { fetchStoreView, invalidateViews, volumesQuery } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { approvedBackupRestore, restoreBackupCommand, type RestoreTerms, undoRestoreCommand } from "#/modules/volumes/restore";
import { StoreRefused } from "#/lib/refusal";
import { runRestoreServerFn } from "#/modules/volumes/volumes.functions";
import { restoreKey } from "#/modules/volumes/volumes.queries";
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
  readonly replaces: { readonly volume: string; readonly reviewed: number } | null;
};

const FOLLOW_COPY_FOR_MS = 10 * 60_000;

export class EnvironmentMoved extends Error {
  constructor() {
    super("This environment changed while you were choosing. Check its mounts and restore again.");
  }
}

type BackupRestoreRun = { readonly volumeId: string; readonly environment: EnvironmentRef; readonly terms: RestoreTerms; readonly step: Signed; readonly expiresAt: number };

function useBackupRestoreRun(organizationSlug: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationKey: restoreKey(organizationSlug),
    mutationFn: async ({ volumeId, environment, terms, step }: BackupRestoreRun) => {
      const until = Date.now() + FOLLOW_COPY_FOR_MS;
      while (Date.now() < until) {
        const { copy } = await runRestoreServerFn({ data: { organizationSlug, environment, volumeId, server: terms.machine, guid: terms.point.guid, approval: JSON.stringify(step) } });
        if (copy === "landed") return;
      }
      throw new Error("Still copying on its server. Try again to follow it.");
    },
    onSettled: (_, __, { environment }) => Promise.all([
      queryClient.invalidateQueries({ queryKey: backupsKey(organizationSlug) }),
      invalidateViews(queryClient, organizationSlug, new Set([environmentKey(environment)])),
    ]),
  });
}

type Staged = Pick<RestoreStaged, "namespace" | "source" | "into" | "birth">;

async function signAndRun(queryClient: QueryClient, run: ReturnType<typeof useBackupRestoreRun>, organizationSlug: string, environment: EnvironmentRef,
  volumeId: string, staged: Staged, server: MachineId, origin: string, record: string, backup: Backup) {
  const approved = await approvedBackupRestore(queryClient, organizationSlug, staged, server,
    { origin, manifest: backup.manifest, record, guid: backup.guid, snappedAt: backup.snappedAt });
  const terms: RestoreTerms = {
    namespace: staged.namespace, machine: server, source: staged.source, sourceBirth: null, into: staged.into, birth: staged.birth,
    point: { guid: backup.guid, takenAtSeconds: Math.floor(backup.snappedAt / 1000) },
  };
  run.mutate({ volumeId, environment, terms, step: approved.approval.answer, expiresAt: approved.expiresAt });
}

function useCommandPerRestore() {
  const minted = useRef(new Map<string, ConfigCommand>());
  const choice = (restore: BackupRestore) => JSON.stringify([restore.environment, restore.name, restore.origin, restore.backup.manifest, restore.server]);
  return {
    reuseOrMint: (restore: BackupRestore) => {
      const command = minted.current.get(choice(restore))
        ?? restoreBackupCommand(restore.environment, restore.name, restore.server, { origin: restore.origin, manifest: restore.backup.manifest, sizeLimit: restore.backup.sizeLimit, snappedAt: restore.backup.snappedAt },
          restore.replaces === null ? undefined : { replaces: restore.replaces.volume, reviewed: restore.replaces.reviewed });
      minted.current.set(choice(restore), command);
      return command;
    },
    forget: (restore: BackupRestore) => minted.current.delete(choice(restore)),
  };
}

export function useReplacedMounts(organizationSlug: string, environment: EnvironmentRef | null, volume: string) {
  const scope = useCollectionScope();
  return useQuery({
    queryKey: [...backupsKey(organizationSlug), "replaced", environment, volume] as const,
    queryFn: environment === null ? skipToken : async () => {
      const view = await fetchStoreView(organizationSlug, scope, volumesQuery(environment));
      const listed = view.volumes.find((candidate) => candidate.name === volume);
      return { reviewed: view.environment.revision, mounts: listed === undefined || listed.shared_writes ? [] : listed.mounts };
    },
    staleTime: Infinity,
    gcTime: 0,
  });
}

export function useBackupRestore(organizationSlug: string) {
  const queryClient = useQueryClient();
  const writer = useStoreWriter(organizationSlug);
  const commands = useCommandPerRestore();
  const run = useBackupRestoreRun(organizationSlug);
  return async (restore: BackupRestore) => {
    const staged = await writer.commit(commands.reuseOrMint(restore), ["conflict"]).catch((error: Error) => {
      throw error instanceof StoreRefused && error.code === "conflict" ? new EnvironmentMoved() : error;
    });
    if (staged.written !== "restored") throw new Error("The restore wasn't staged. Try again.");
    commands.forget(restore);
    await signAndRun(queryClient, run, organizationSlug, restore.environment, staged.volume.id, staged, restore.server, restore.origin, restore.record, restore.backup)
      .catch(async (error: Error) => {
        await writer.commit(undoRestoreCommand(restore.environment, staged, restore.replaces?.volume ?? restore.name)).catch(() => undefined);
        throw error;
      });
    return staged.volume;
  };
}

export function useBackupRestoreRetry(organizationSlug: string, environment: EnvironmentRef) {
  const queryClient = useQueryClient();
  const overview = useQuery(backupsQuery(organizationSlug));
  const run = useBackupRestoreRun(organizationSlug);
  return (volumeId: string, restore: RestoreListing, namespace: string | null) => {
    const read = overview.data;
    const { backup, source, into, birth } = restore;
    if (read?.state !== "ready" || backup === undefined || source === undefined || into === undefined || birth?.first_on === undefined || namespace === null) return null;
    const listed = read.volumes.find((volume) => volume.origin === backup.origin)?.backups.find((candidate) => candidate.manifest === backup.manifest);
    if (listed === undefined) return null;
    const server = birth.first_on;
    return () => signAndRun(queryClient, run, organizationSlug, environment, volumeId, { namespace, source, into, birth }, server, backup.origin, read.bucket.record, listed);
  };
}
