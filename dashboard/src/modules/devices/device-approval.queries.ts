/** @data-source remote: the Device request `ployz login` files, polled every 2s while the sign-in page waits for it or its approval can still be refused */
import { queryOptions } from "@tanstack/react-query";
import { deviceApprovalServerFn } from "#/modules/devices/device-approval.functions";

const POLL_MS = 2_000;
const APPROVAL_WINDOW_MS = 10 * 60_000;

export function deviceApprovalQueryOptions(organizationSlug: string, code: string) {
  return queryOptions({
    queryKey: ["device-approval", organizationSlug, code] as const,
    queryFn: () => deviceApprovalServerFn({ data: { organizationSlug, code } }),
    staleTime: 0,
    refetchInterval: ({ state: { data } }) => {
      if (data === null || data === undefined) return POLL_MS;
      const open = data.kind === "request" && data.approvedAt !== null && Date.now() - Date.parse(data.approvedAt) < APPROVAL_WINDOW_MS;
      return open ? POLL_MS : false;
    },
  });
}
