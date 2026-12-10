/** @data-source remote: an Environment's latest restart, start or stop per Service and how many containers it moved; prefetched by the Service drawer loader and invalidated by the change stream as each container's move is written */
import { queryOptions, useQuery } from "@tanstack/react-query";
import { latestEnvironmentServiceActsServerFn } from "./service-act.functions";
import { defineChange } from "#/collections/change-log/declare";

/** The change stream's `service_act` invalidates this root. */
export const serviceActKeys = { all: ["service-act"] as const };

export const serviceActChange = defineChange({
  name: "service_act",
  sources: ["service_act"],
  invalidate: (_slug, scope) => void scope.queryClient.invalidateQueries({ queryKey: serviceActKeys.all }),
});

type EnvironmentSubject = { readonly organizationSlug: string; readonly environmentId: string };
type Subject = EnvironmentSubject & { readonly service: string };

export function environmentServiceActsQueryOptions(subject: EnvironmentSubject) {
  return queryOptions({
    queryKey: [...serviceActKeys.all, subject.organizationSlug, subject.environmentId] as const,
    queryFn: () => latestEnvironmentServiceActsServerFn({ data: subject }),
    staleTime: 60_000,
  });
}

export function useLatestServiceAct(subject: Subject) {
  return useQuery({
    ...environmentServiceActsQueryOptions({ organizationSlug: subject.organizationSlug, environmentId: subject.environmentId }),
    enabled: subject.service !== "",
    select: (byService) => byService[subject.service] ?? null,
  }).data;
}
