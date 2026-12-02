import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { usePendingAttempt } from "#/hooks/use-pending-attempt";
import { toErrorMessage } from "#/lib/error-message";
import { moveAlert, moveBadge } from "./service-move";
import { moveServiceServerFn } from "./service-move.functions";
import { serviceMoveKeys, useLatestServiceMove } from "./service-move.queries";

type Subject = { readonly organizationSlug: string; readonly environmentId: string; readonly service: string };

/** The request id is minted here so a retried POST admits the same move instead of a second one. */
export function useServiceMove(subject: Subject) {
  const queryClient = useQueryClient();
  const latest = useLatestServiceMove(subject);
  const [requested, setRequested, arrived] = usePendingAttempt<{ readonly id: string }, typeof latest>(
    latest,
    ({ id }, row) => row?.id === id,
  );

  const move = (from: string, to: string) => {
    const requestId = crypto.randomUUID();
    setRequested({ id: requestId });
    moveServiceServerFn({ data: { ...subject, from, to, requestId } }).then(
      (result) => {
        setRequested((current) => (current?.id === requestId ? { id: result.id } : current));
        void queryClient.invalidateQueries({ queryKey: serviceMoveKeys.all });
      },
      (error: Error) => {
        setRequested((current) => (current?.id === requestId ? null : current));
        toast.error(toErrorMessage(error, `Could not move ${subject.service}`));
      },
    );
  };

  const pending = requested !== null && !arrived;
  return { badge: moveBadge(latest, pending), alert: pending ? null : moveAlert(latest), move };
}

export type ServiceMove = ReturnType<typeof useServiceMove>;
