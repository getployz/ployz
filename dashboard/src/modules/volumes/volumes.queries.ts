/** @data-source remote: where each Volume's data lives and its snapshots, read from its Servers while a page shows them */
import { queryOptions, skipToken, useMutation, useMutationState, useQuery, useQueryClient } from "@tanstack/react-query";
import type { Placed, Places, Signed } from "@ployz/sdk";
import type { RestoreTerms } from "./restore";
import type { EnvironmentRef } from "@ployz/sdk";
import { approvedMirrorRemoval } from "./mirror-approval";
import { dockerVolumeName } from "#/modules/runtime/naming";
import type { FailoverChoice, MachineId, RestoreStaged } from "@ployz/sdk";
import { approvedConfirmation } from "./confirmation";
import { approvedRetire } from "./retire";
import {
  addMirrorServerFn, confirmStartServerFn, readEnvironmentPlacesServerFn, recordStartServerFn, readFailoverChoicesServerFn, readFailoverTermsServerFn, readSnapshotsServerFn,
  readStartAnywayTermsServerFn, removeMirrorServerFn, retireOldCopyServerFn, runRestoreServerFn, takeSnapshotServerFn,
} from "./volumes.functions";

const placesKey = (organizationSlug: string, environment: EnvironmentRef) => ["volume-places", organizationSlug, environment.project, environment.environment] as const;
const snapshotsKey = (organizationSlug: string, volumeId: string) => ["volume-snapshots", organizationSlug, volumeId] as const;

/** A Mirror's copy moves on its own, so its progress is read again while the page is open. */
export const placesQuery = (organizationSlug: string, environment: EnvironmentRef) => queryOptions({
  queryKey: placesKey(organizationSlug, environment),
  queryFn: () => readEnvironmentPlacesServerFn({ data: { organizationSlug, environment } }),
  staleTime: 10_000,
  refetchInterval: 15_000,
});

export const snapshotsQuery = (organizationSlug: string, environment: EnvironmentRef, volumeId: string, server: string) => queryOptions({
  queryKey: [...snapshotsKey(organizationSlug, volumeId), server],
  queryFn: () => readSnapshotsServerFn({ data: { organizationSlug, environment, volumeId, server } }),
  staleTime: 30_000,
});

/** Read only while a Volume's writer is down, so the way out names the Mirror the Engine would start from. */
export const failoverChoicesQuery = (organizationSlug: string, environment: EnvironmentRef, volumeId: string) => queryOptions({
  queryKey: ["volume-failover-choices", organizationSlug, volumeId] as const,
  queryFn: () => readFailoverChoicesServerFn({ data: { organizationSlug, environment, volumeId } }),
  staleTime: 10_000,
  refetchInterval: 15_000,
});

/** What starting a Volume's Service again on `server`, the Server a move left, would sign: read from that Server's record. */
export const startAnywayTermsQuery = (organizationSlug: string, environment: EnvironmentRef, volumeId: string, server: MachineId | null) => queryOptions({
  queryKey: ["volume-start-anyway", organizationSlug, volumeId, server] as const,
  queryFn: server === null ? skipToken : () => readStartAnywayTermsServerFn({ data: { organizationSlug, environment, volumeId, server } }),
  staleTime: 10_000,
});

/**
 * One dialog's way through a confirmation: the person's signed approval once there is one, and whether its target took
 * it. A retry after the Store's write failed only records; one after the target refused signs fresh terms.
 */
export type StartProgress = { approval: string | null; taken: boolean };

/**
 * Take a Volume's Service past a Server that isn't answering, under the person's passkey approval of the terms the
 * Engine reads: on a Mirror into the Volume a restore `staged` (a failover), or again on the Server a move left (Start
 * anyway). The terms are read when the person confirms, so the approval's window starts then; the Store records it once
 * the target took it.
 */
export function useConfirmStart(organizationSlug: string, environment: EnvironmentRef, volumeId: string) {
  const queryClient = useQueryClient();
  const settled = () => queryClient.invalidateQueries({ queryKey: placesKey(organizationSlug, environment) });
  const run = async (progress: StartProgress, failover: boolean, read: () => Promise<Parameters<typeof approvedConfirmation>>) => {
    progress.approval ??= await approvedConfirmation(...await read());
    if (!progress.taken) {
      await confirmStartServerFn({ data: { organizationSlug, approval: progress.approval } }).catch((refused: Error) => {
        progress.approval = null;
        throw refused;
      });
      progress.taken = true;
    }
    return recordStartServerFn({ data: { organizationSlug, environment, failover, approval: progress.approval } });
  };
  return {
    failover: useMutation({
      mutationFn: ({ progress, choice, service, staged }: { progress: StartProgress; choice: FailoverChoice; service: string; staged: RestoreStaged }) =>
        run(progress, true, async () => [
          await readFailoverTermsServerFn({ data: {
            organizationSlug, environment, volumeId, service, choice: JSON.stringify(choice), staged: JSON.stringify(staged) } }),
          { target: choice.server, lossSeconds: Math.floor(choice.taken_at / 1000) },
        ]),
      onSettled: settled,
    }),
    startAnyway: useMutation({
      mutationFn: ({ progress, server, lossSeconds }: { progress: StartProgress; server: MachineId; lossSeconds: number }) =>
        run(progress, false, async () => [await readStartAnywayTermsServerFn({ data: { organizationSlug, environment, volumeId, server } }), { target: server, lossSeconds }]),
      onSettled: settled,
    }),
  };
}

/** Retire an old copy a deploy found on a Server it went past, under the person's passkey approval of exactly that one. */
export function useRetireOldCopy(organizationSlug: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (old: Parameters<typeof approvedRetire>[2]) =>
      retireOldCopyServerFn({ data: { organizationSlug, approval: await approvedRetire(queryClient, organizationSlug, old) } }),
  });
}

export function useVolumeActions(organizationSlug: string, environment: EnvironmentRef, volumeId: string) {
  const queryClient = useQueryClient();
  const settled = () => Promise.all([
    queryClient.invalidateQueries({ queryKey: placesKey(organizationSlug, environment) }),
    queryClient.invalidateQueries({ queryKey: snapshotsKey(organizationSlug, volumeId) }),
  ]);
  const data = { organizationSlug, environment, volumeId };
  return {
    addMirror: useMutation({ mutationFn: (to: string) => addMirrorServerFn({ data: { ...data, to } }), onSettled: settled }),
    removeMirror: useMutation({
      mutationFn: async (mirror: Placed) => {
        const read = queryClient.getQueryData(placesQuery(organizationSlug, environment).queryKey);
        const home = read?.kind === "read" ? read.places[volumeId]?.machine ?? null : null;
        if (read?.kind !== "read" || read.namespace === null || home === null) throw new Error("Waiting for your servers.");
        const approval = await approvedMirrorRemoval(queryClient, organizationSlug,
          { namespace: read.namespace, volumeMachine: home, volume: dockerVolumeName(read.namespace, volumeId), mirror });
        return removeMirrorServerFn({ data: { ...data, server: mirror.machine, approval } });
      },
      onSettled: settled,
    }),
    takeSnapshot: useMutation({
      mutationFn: ({ server, request }: { server: string; request: string }) => takeSnapshotServerFn({ data: { ...data, server, request } }),
      onSettled: settled,
    }),
  };
}

export type VolumePlaces =
  | { readonly status: "loading" }
  | { readonly status: "unread"; readonly message: string }
  /** `places` is null for a Volume not deployed as a Managed volume. */
  | { readonly status: "read"; readonly places: Places | null };

/** Where one Volume's data lives, from the Environment's one read of its Servers. */
export function useVolumePlaces(organizationSlug: string, environment: EnvironmentRef, volumeId: string): VolumePlaces {
  const { data } = useQuery(placesQuery(organizationSlug, environment));
  if (data === undefined) return { status: "loading" };
  if (data.kind === "unread") return { status: "unread", message: data.message };
  return { status: "read", places: data.places[volumeId] ?? null };
}

const restoreKey = (organizationSlug: string) => ["volume-restore", organizationSlug] as const;
type RestoreRun = { readonly volumeId: string; readonly terms: RestoreTerms; readonly step: Signed };

/**
 * Run an approved restore: the Server clones the snapshot into the new Volume, and Cloud records the step once the clone
 * is whole, which lets a Deploy start on it. The new Volume reads Restoring while this runs.
 */
export function useRestoreRun(organizationSlug: string, environment: EnvironmentRef) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationKey: restoreKey(organizationSlug),
    mutationFn: async ({ terms, step }: RestoreRun) => {
      const seed = { name: terms.source, into: terms.into, guid: terms.point.guid };
      const { copy } = await runRestoreServerFn({ data: { organizationSlug, environment, server: terms.machine, seed, approval: JSON.stringify(step) } });
      if (copy !== "landed") throw new Error("The copy is still running on its server. Restore again to finish it.");
    },
    onSettled: () => queryClient.invalidateQueries({ queryKey: placesKey(organizationSlug, environment) }),
  });
}

/** Whether `volumeId`'s restore is running here, and why the last one here failed. */
export function useRestoreProgress(organizationSlug: string, volumeId: string) {
  const runs = useMutationState({
    filters: { mutationKey: restoreKey(organizationSlug) },
    // SAFETY: every mutation under restoreKey is useRestoreRun's, whose variables are a RestoreRun.
    select: (mutation) => ({ status: mutation.state.status, run: mutation.state.variables as RestoreRun | undefined, error: mutation.state.error }),
  }).filter((entry) => entry.run?.volumeId === volumeId);
  const last = runs.at(-1);
  return { running: last?.status === "pending", error: last?.status === "error" ? last.error?.message ?? null : null };
}
