/** @data-source remote: a Service's latest move to another Server; the change stream refetches it as the move's row changes */
import { useQuery } from "@tanstack/react-query";
import { latestServiceMoveServerFn, moveDestinationsServerFn } from "./service-move.functions";
import { defineChange } from "#/collections/change-log/declare";

export const serviceMoveKeys = { all: ["service-move"] as const };

export const serviceMoveChange = defineChange({
  name: "service_move",
  sources: ["service_move"],
  invalidate: (_slug, scope) => void scope.queryClient.invalidateQueries({ queryKey: serviceMoveKeys.all }),
});

type Subject = { readonly organizationSlug: string; readonly environmentId: string; readonly service: string };

export function useLatestServiceMove(subject: Subject) {
  return useQuery({
    queryKey: [...serviceMoveKeys.all, subject.organizationSlug, subject.environmentId, subject.service] as const,
    queryFn: () => latestServiceMoveServerFn({ data: subject }),
    staleTime: 60_000,
    enabled: subject.service !== "",
  }).data;
}

export function useMoveDestinations(subject: Subject & { readonly from: string | null }, { enabled }: { readonly enabled: boolean }) {
  const { from } = subject;
  return useQuery({
    queryKey: ["service-move-destinations", subject.organizationSlug, subject.environmentId, subject.service, from] as const,
    queryFn: () => moveDestinationsServerFn({ data: { ...subject, from: from ?? "" } }),
    enabled: enabled && from !== null,
    staleTime: 0,
    retry: false,
  });
}
