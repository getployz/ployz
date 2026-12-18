/** @data-source remote: the copies and unowned roots deleted Volumes left on one Server, read when its page opens */
import { queryOptions, useMutation, useQueryClient } from "@tanstack/react-query";
import { organizationTrashKey, serverTrashKey } from "#/modules/trash/trash.queries";
import { listServerLeftoversServerFn, trashOrphanRootServerFn } from "./volume-run.leftovers.functions";

export const serverLeftoversKey = (organizationSlug: string, machineId: string) => ["volume-leftovers", organizationSlug, machineId] as const;

export const serverLeftovers = (organizationSlug: string, machineId: string) => queryOptions({
  queryKey: serverLeftoversKey(organizationSlug, machineId),
  queryFn: () => listServerLeftoversServerFn({ data: { organizationSlug, machineId } }),
  staleTime: 60_000,
});

export function useTrashOrphanRoot(organizationSlug: string, machineId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (dockerVolume: string) => trashOrphanRootServerFn({ data: { organizationSlug, machineId, dockerVolume } }),
    onSuccess: () => Promise.all([
      queryClient.invalidateQueries({ queryKey: serverLeftoversKey(organizationSlug, machineId) }),
      queryClient.invalidateQueries({ queryKey: serverTrashKey(organizationSlug, machineId) }),
      queryClient.invalidateQueries({ queryKey: organizationTrashKey(organizationSlug) }),
    ]),
  });
}
