import type { ListedSnapshot, MachineId, Places, VolumeBirth } from "@ployz/sdk";

export type EnvironmentPlaces =
  | { readonly kind: "read"; readonly namespace: string | null; readonly places: Readonly<Record<string, Places>> }
  | { readonly kind: "unread"; readonly message: string };

export type VolumeSnapshots =
  | { readonly kind: "read"; readonly snapshots: readonly ListedSnapshot[] }
  | { readonly kind: "unread"; readonly message: string };

/** Whether a staged restore birth lets only `machine` begin its data: marked restored, first on that Server, adopting nothing. */
export const restoreLandsOn = (birth: VolumeBirth, machine: MachineId) =>
  birth.restored === true && birth.first_on === machine && birth.adopts === undefined;
