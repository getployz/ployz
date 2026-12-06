import type { FailoverChoice, ListedSnapshot, Places } from "@ployz/sdk";

export type EnvironmentPlaces =
  | { readonly kind: "read"; readonly namespace: string | null; readonly places: Readonly<Record<string, Places>> }
  | { readonly kind: "unread"; readonly message: string };

export type VolumeSnapshots =
  | { readonly kind: "read"; readonly snapshots: readonly ListedSnapshot[] }
  | { readonly kind: "unread"; readonly message: string };

export type FailoverChoices =
  | { readonly kind: "read"; readonly choices: readonly FailoverChoice[] }
  | { readonly kind: "unread"; readonly message: string };

export type FailoverOffer =
  | { readonly kind: "restore"; readonly choice: FailoverChoice }
  | { readonly kind: "blocked"; readonly reason: string };

export function failoverOffer(choices: readonly FailoverChoice[]): FailoverOffer | null {
  const choice = choices.find((one) => one.blocked === undefined);
  if (choice !== undefined) return { kind: "restore", choice };
  const reasons = [...new Set(choices.flatMap((one) => one.blocked === undefined ? [] : [one.blocked]))];
  return reasons.length === 0 ? null : { kind: "blocked", reason: reasons.map((reason) => `${reason.charAt(0).toUpperCase()}${reason.slice(1)}.`).join(" ") };
}
