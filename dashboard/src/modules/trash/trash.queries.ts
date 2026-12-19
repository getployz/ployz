/** @data-source remote: Server Trash and Organization Trash, read from Servers on demand when their pages open */
import { queryOptions } from "@tanstack/react-query";
import { listOrganizationTrashServerFn, listServerTrashServerFn } from "./trash.functions";

export const serverTrashKey = (organizationSlug: string, machineId: string) => ["server-trash", organizationSlug, machineId] as const;

export const serverTrash = (organizationSlug: string, machineId: string) => queryOptions({
  queryKey: serverTrashKey(organizationSlug, machineId),
  queryFn: () => listServerTrashServerFn({ data: { organizationSlug, machineId } }),
  staleTime: 60_000,
});

export const organizationTrashKey = (organizationSlug: string) => ["organization-trash", organizationSlug] as const;

export const organizationTrash = (organizationSlug: string) => queryOptions({
  queryKey: organizationTrashKey(organizationSlug),
  queryFn: () => listOrganizationTrashServerFn({ data: { organizationSlug } }),
  staleTime: 60_000,
});
