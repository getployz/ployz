/** @data-source remote: the Device request `ployz login` files, polled every 2s while the sign-in page waits for it or its approval can still be refused */
import { queryOptions } from "@tanstack/react-query";
import { deviceApprovalServerFn } from "#/modules/devices/device-approval.functions";

const POLL_MS = 2_000;

export function deviceApprovalQueryOptions(organizationSlug: string, code: string) {
  return queryOptions({
    queryKey: ["device-approval", organizationSlug, code] as const,
    queryFn: () => deviceApprovalServerFn({ data: { organizationSlug, code } }),
    staleTime: 0,
    refetchInterval: ({ state: { data } }) => {
      if (data === null || data === undefined) return POLL_MS;
      return data.kind === "request" && data.approved ? POLL_MS : false;
    },
  });
}
