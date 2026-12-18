/** @data-source remote: an Environment's latest Service moves to another Server; prefetched by the Service drawer loader and invalidated by the change stream as each move's row changes */
import { queryOptions, useQuery } from "@tanstack/react-query";
import { latestEnvironmentServiceMovesServerFn, moveChoicesServerFn } from "./service-move.functions";
import { defineChange } from "#/collections/change-log/declare";

export const serviceMoveKeys = { all: ["service-move"] as const };

export const serviceMoveChange = defineChange({
  name: "service_move",
  sources: ["service_move"],
  invalidate: (_slug, scope) => void scope.queryClient.invalidateQueries({ queryKey: serviceMoveKeys.all }),
});

type EnvironmentSubject = { readonly organizationSlug: string; readonly environmentId: string };
type Subject = EnvironmentSubject & { readonly service: string };

export function environmentServiceMovesQueryOptions(subject: EnvironmentSubject) {
  return queryOptions({
    queryKey: [...serviceMoveKeys.all, subject.organizationSlug, subject.environmentId] as const,
    queryFn: () => latestEnvironmentServiceMovesServerFn({ data: subject }),
    staleTime: 60_000,
  });
}

export function useLatestServiceMove(subject: Subject) {
  return useQuery({
    ...environmentServiceMovesQueryOptions({ organizationSlug: subject.organizationSlug, environmentId: subject.environmentId }),
    enabled: subject.service !== "",
    select: (byService) => byService[subject.service] ?? null,
  }).data;
}

export function useMoveChoices(subject: Subject, { enabled }: { readonly enabled: boolean }) {
  return useQuery({
    queryKey: ["service-move-choices", subject.organizationSlug, subject.environmentId, subject.service] as const,
    queryFn: () => moveChoicesServerFn({ data: subject }),
    enabled,
    staleTime: 0,
    retry: false,
  });
}
