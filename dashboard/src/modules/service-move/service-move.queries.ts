/** @data-source remote: a Service's latest move to another Server; the change stream refetches it as the move's row changes */
import { useQuery } from "@tanstack/react-query";
import { latestServiceMoveServerFn, moveDestinationsServerFn } from "./service-move.functions";
import { defineChange } from "#/collections/change-log/declare";

/** The change stream's `service_move` invalidates this root. */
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

/** Where the copy on `from` could move now; read only while the dialog is open. */
export function useMoveDestinations(subject: Subject & { readonly from: string | null }) {
  const { from } = subject;
  return useQuery({
    queryKey: ["service-move-destinations", subject.organizationSlug, subject.environmentId, subject.service, from] as const,
    queryFn: () => moveDestinationsServerFn({ data: { ...subject, from: from ?? "" } }),
    enabled: from !== null,
    staleTime: 0,
    retry: false,
  });
}
