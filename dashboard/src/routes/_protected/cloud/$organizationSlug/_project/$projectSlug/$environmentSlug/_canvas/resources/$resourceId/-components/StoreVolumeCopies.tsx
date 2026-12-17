import type { EnvironmentRef } from "@ployz/sdk";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { holdersOf } from "#/modules/volume-placement/resize-check";
import { useActiveVolumeRuns, useVolumeMembers } from "#/modules/volume-run/volume-run.queries";

/** Who holds a copy of `volumeId` and whether a Volume run is active on it: only what the Settings grow row needs. */
export function useVolumeStorageHolders(organizationSlug: string, environment: EnvironmentRef, volumeId: string) {
  const lens = useRuntimeLens(organizationSlug);
  const members = useVolumeMembers(organizationSlug, environment, volumeId).data;
  const running = useActiveVolumeRuns(organizationSlug).data?.find((run) => run.volume_id === volumeId) ?? null;
  return {
    holders: holdersOf(members, lens.status === "observed" ? lens.machines : null),
    running,
  };
}
