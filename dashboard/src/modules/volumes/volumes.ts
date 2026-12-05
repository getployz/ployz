import type { FailoverChoice, ListedSnapshot, Places } from "@ployz/sdk";

/**
 * Every deployed Managed volume's places in one Environment, by Volume id, or why the Servers couldn't say. `namespace` is
 * the Environment's, which a signed Mirror removal names.
 */
export type EnvironmentPlaces =
  | { readonly kind: "read"; readonly namespace: string | null; readonly places: Readonly<Record<string, Places>> }
  | { readonly kind: "unread"; readonly message: string };

export type VolumeSnapshots =
  | { readonly kind: "read"; readonly snapshots: readonly ListedSnapshot[] }
  | { readonly kind: "unread"; readonly message: string };

export type FailoverChoices =
  | { readonly kind: "read"; readonly choices: readonly FailoverChoice[] }
  | { readonly kind: "unread"; readonly message: string };
