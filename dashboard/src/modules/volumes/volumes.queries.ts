/** @data-source remote: where each Volume's data lives and its snapshots, read from its Servers while a page shows them */
import { queryOptions, useMutation, useMutationState, useQuery, useQueryClient } from "@tanstack/react-query";
import type { Placed, Places, Signed } from "@ployz/sdk";
import type { RestoreTerms } from "./restore";
import type { EnvironmentRef } from "@ployz/sdk";
import { approvedMirrorRemoval } from "./mirror-approval";
import { dockerVolumeName } from "#/modules/runtime/naming";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { invalidateViews } from "#/modules/config-store/store-view.queries";
import { approvedRetire } from "./retire";
import type { Approval } from "#/modules/passkeys/browser-session";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import {
  addMirrorServerFn, readEnvironmentPlacesServerFn, readSnapshotsServerFn, removeMirrorServerFn, retireOldCopyServerFn, runRestoreServerFn, takeSnapshotServerFn,
} from "./volumes.functions";

const placesKey = (organizationSlug: string, environment: EnvironmentRef) => ["volume-places", organizationSlug, environment.project, environment.environment] as const;
const snapshotsKey = (organizationSlug: string, volumeId: string) => ["volume-snapshots", organizationSlug, volumeId] as const;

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

export function useRetireOldCopy(organizationSlug: string) {
  const queryClient = useQueryClient();
  const owner = useSessionOwner(organizationSlug);
  return {
    approve: (old: Parameters<typeof approvedRetire>[3]) => approvedRetire(queryClient, organizationSlug, owner, old),
    send: (approval: string) => retireOldCopyServerFn({ data: { organizationSlug, approval } }),
  };
}

export function useVolumeActions(organizationSlug: string, environment: EnvironmentRef, volumeId: string) {
  const queryClient = useQueryClient();
  const owner = useSessionOwner(organizationSlug);
  const settled = () => Promise.all([
    queryClient.invalidateQueries({ queryKey: placesKey(organizationSlug, environment) }),
    queryClient.invalidateQueries({ queryKey: snapshotsKey(organizationSlug, volumeId) }),
  ]);
  const data = { organizationSlug, environment, volumeId };
  return {
    addMirror: useMutation({ mutationFn: (to: string) => addMirrorServerFn({ data: { ...data, to } }), onSettled: settled }),
    approveMirrorRemoval: async (mirror: Placed) => {
      const read = queryClient.getQueryData(placesQuery(organizationSlug, environment).queryKey);
      const home = read?.kind === "read" ? read.places[volumeId]?.machine ?? null : null;
      if (read?.kind !== "read" || read.namespace === null || home === null) throw new Error("Waiting for your servers.");
      return approvedMirrorRemoval(queryClient, organizationSlug, owner,
        { namespace: read.namespace, volumeMachine: home, volume: dockerVolumeName(read.namespace, volumeId), mirror });
    },
    removeMirror: useMutation({
      mutationFn: ({ mirror, approval }: { mirror: Placed; approval: string }) => removeMirrorServerFn({ data: { ...data, server: mirror.machine, approval } }),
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
  | { readonly status: "read"; readonly places: Places | null };

export function useVolumePlaces(organizationSlug: string, environment: EnvironmentRef, volumeId: string): VolumePlaces {
  const { data } = useQuery(placesQuery(organizationSlug, environment));
  if (data === undefined) return { status: "loading" };
  if (data.kind === "unread") return { status: "unread", message: data.message };
  return { status: "read", places: data.places[volumeId] ?? null };
}

export const restoreKey = (organizationSlug: string) => ["volume-restore", organizationSlug] as const;
type RestoreRun = { readonly volumeId: string; readonly terms: RestoreTerms; readonly step: Approval<Signed>; readonly expiresAt: number };

export function useRestoreRun(organizationSlug: string, environment: EnvironmentRef) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationKey: restoreKey(organizationSlug),
    mutationFn: async ({ volumeId, terms, step }: RestoreRun) => {
      const { copy } = await step.send((signed) =>
        runRestoreServerFn({ data: { organizationSlug, environment, volumeId, server: terms.machine, guid: terms.point.guid, approval: JSON.stringify(signed) } }));
      if (copy !== "landed") throw new Error("The copy is still running on its server. Try again to finish it.");
    },
    onSettled: () => Promise.all([
      queryClient.invalidateQueries({ queryKey: placesKey(organizationSlug, environment) }),
      invalidateViews(queryClient, organizationSlug, new Set([environmentKey(environment)])),
    ]),
  });
}

export function useRestoreProgress(organizationSlug: string, volumeId: string) {
  const runs = useMutationState({
    filters: { mutationKey: restoreKey(organizationSlug) },
    // SAFETY: only useRestoreRun's mutations carry restoreKey, and their variables are a RestoreRun.
    select: (mutation) => ({ status: mutation.state.status, run: mutation.state.variables as RestoreRun | undefined, error: mutation.state.error }),
  }).filter((entry) => entry.run?.volumeId === volumeId);
  const last = runs.at(-1);
  return { running: last?.status === "pending", failed: last?.status === "error" && last.run !== undefined ? { run: last.run, error: last.error } : null };
}
