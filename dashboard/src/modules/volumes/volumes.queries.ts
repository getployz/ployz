/** @data-source remote: no Volume places; every read answers unread */
import { queryOptions, useQuery } from "@tanstack/react-query";
import type { Places } from "@ployz/sdk";
import { type EnvironmentRef } from "#/modules/config-store/store-view-types";

type EnvironmentPlaces =
  | { readonly kind: "unread"; readonly message: string }
  | { readonly kind: "read"; readonly namespace: string | null; readonly places: Readonly<Record<string, Places>> };

const UNREAD: EnvironmentPlaces = { kind: "unread", message: "Cloud no longer knows where your Volumes live." };

/** Where each of an Environment's Volumes lives: unread, since Cloud doesn't know an Environment's Volumes. */
export const placesQuery = (organizationSlug: string, environment: EnvironmentRef) => queryOptions({
  queryKey: ["volume-places", organizationSlug, environment.project, environment.environment] as const,
  queryFn: async (): Promise<EnvironmentPlaces> => UNREAD,
  staleTime: Infinity,
});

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

/** Whether a restore of `volumeId` runs in this tab: never. */
export function useRestoreProgress(_organizationSlug: string, _volumeId: string) {
  return { running: false, failed: null };
}
