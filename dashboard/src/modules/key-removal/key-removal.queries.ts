/** @data-source remote: former members whose passkeys and Devices are still being removed from the Organization's Servers, read by Settings → Members; polled every 5 seconds while one is under way, since the Servers answer on Cloud's sweep and no Cloud write announces it */
import { queryOptions } from "@tanstack/react-query";
import { keyRemovalsServerFn } from "#/modules/key-removal/key-removal.functions";

export type KeyRemovalsView = Awaited<ReturnType<typeof keyRemovalsServerFn>>;
export type KeyRemoval = KeyRemovalsView["removals"][number];

const UNDER_WAY_POLL_MS = 5_000;

export function keyRemovalsQueryOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["key-removals", organizationSlug],
    queryFn: ({ signal }) => keyRemovalsServerFn({ data: { organizationSlug }, signal }),
    staleTime: 0,
    refetchInterval: (query) => (query.state.data?.removals.length ?? 0) > 0 ? UNDER_WAY_POLL_MS : false,
  });
}
