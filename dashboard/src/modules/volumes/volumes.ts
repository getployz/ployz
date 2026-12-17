import type { ListedSnapshot, Places } from "@ployz/sdk";

export type EnvironmentPlaces =
  | { readonly kind: "read"; readonly namespace: string | null; readonly places: Readonly<Record<string, Places>> }
  | { readonly kind: "unread"; readonly message: string };

export type VolumeSnapshots =
  | { readonly kind: "read"; readonly snapshots: readonly ListedSnapshot[] }
  | { readonly kind: "unread"; readonly message: string };
