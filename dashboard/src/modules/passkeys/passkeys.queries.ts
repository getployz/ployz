/** @data-source remote: your passkeys and Devices and what each Server says of them, members' passkeys waiting for an owner or admin to trust them, prefetched by the Security page, and the bare list the passkey page loads; polled every 5 seconds while one waits, since it is approved from a trusted device's `ployz device approve` and no Cloud write announces it */
import { queryOptions } from "@tanstack/react-query";
import { listPasskeysServerFn, ownPasskeysServerFn, trustAsksServerFn } from "#/modules/passkeys/passkeys.functions";

export type PasskeysView = Awaited<ReturnType<typeof listPasskeysServerFn>>;
export type PasskeyRow = PasskeysView["passkeys"][number];
export type ServerTrust = PasskeyRow["servers"][number];
export type DeviceRow = PasskeysView["devices"][number];
export type TrustAsksView = Awaited<ReturnType<typeof trustAsksServerFn>>;
export type TrustAsk = TrustAsksView["asks"][number];

/** Whether every Server Cloud reads lists the passkey. None read, none trusted. */
export const trustedEverywhere = (passkey: PasskeyRow) =>
  passkey.servers.length > 0 && passkey.servers.every((server) => server.approval !== null && server.approval !== "unanswered");

const UNTIL_APPROVED_POLL_MS = 5_000;

export function passkeysQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["passkeys", organizationSlug],
    queryFn: ({ signal }) => listPasskeysServerFn({ data: { organizationSlug }, signal }),
    staleTime: 0,
    refetchInterval: (query) =>
      query.state.data?.passkeys.some((passkey) => !trustedEverywhere(passkey)) ? UNTIL_APPROVED_POLL_MS : false,
  });
}

/** The passkeys you filed, as the passkey page shows them before any Organization's Servers answer. */
export function ownPasskeysQueryOptions() {
  return queryOptions({
    queryKey: ["passkeys", "own"],
    queryFn: ({ signal }) => ownPasskeysServerFn({ signal }),
    staleTime: 0,
  });
}

/** Members' passkeys waiting for an owner or admin to trust them, polled while one waits. */
export function trustAsksQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["passkeys", organizationSlug, "asks"],
    queryFn: ({ signal }) => trustAsksServerFn({ data: { organizationSlug }, signal }),
    staleTime: 0,
    refetchInterval: (query) => (query.state.data?.asks.length ?? 0) > 0 ? UNTIL_APPROVED_POLL_MS : false,
  });
}
