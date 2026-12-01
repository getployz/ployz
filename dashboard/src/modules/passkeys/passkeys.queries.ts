/** @data-source remote: your passkeys and what one Server says of each, prefetched by the Account page, and the bare list the passkey page loads; polled every 5 seconds while one waits, since it is approved from a trusted device's `ployz device approve` and no Cloud write announces it */
import { queryOptions } from "@tanstack/react-query";
import { listPasskeysServerFn, ownPasskeysServerFn } from "#/modules/passkeys/passkeys.functions";

export type PasskeysView = Awaited<ReturnType<typeof listPasskeysServerFn>>;
export type PasskeyRow = PasskeysView["passkeys"][number];
export type ServerTrust = PasskeyRow["servers"][number];

/** Whether every Server Cloud reads lists the passkey. None read, none trusted. */
export const trustedEverywhere = (passkey: PasskeyRow) =>
  passkey.servers.length > 0 && passkey.servers.every((server) => server.approval !== null && server.approval !== "unanswered");

const WAITING_POLL_MS = 5_000;

/**
 * Your passkeys in this Organization and what a Server says of each. Approval happens from a trusted device, where no
 * Cloud write announces it, so the list asks again every few seconds while a Server still lacks one.
 */
export function passkeysQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["passkeys", organizationSlug],
    queryFn: ({ signal }) => listPasskeysServerFn({ data: { organizationSlug }, signal }),
    staleTime: 0,
    refetchInterval: (query) =>
      query.state.data?.passkeys.some((passkey) => !trustedEverywhere(passkey)) ? WAITING_POLL_MS : false,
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
