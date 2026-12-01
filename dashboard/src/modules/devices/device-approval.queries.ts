/** @data-source remote: the Device request `ployz login` files, polled every 2s while the sign-in page waits for it */
import { queryOptions } from "@tanstack/react-query";
import { deviceApprovalServerFn } from "#/modules/devices/device-approval.functions";

const POLL_MS = 2_000;

export function deviceApprovalQueryOptions(organizationSlug: string, code: string) {
  return queryOptions({
    queryKey: ["device-approval", organizationSlug, code] as const,
    queryFn: () => deviceApprovalServerFn({ data: { organizationSlug, code } }),
    staleTime: 0,
    refetchInterval: (query) => (query.state.data === null || query.state.data === undefined ? POLL_MS : false),
  });
}
