import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import { useRoleGate } from "#/modules/organization/members.queries";
import { JoinApprovalRow } from "#/modules/machines/add-server/join-approval";
import type { PendingJoin } from "#/modules/machines/add-server/join-refusal";
import { claimsLiveQueryOptions, pendingJoinsKey, pendingJoinsQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";
import { SERVER_ROW_GRID } from "./server-row";

export function usePendingJoins(organizationSlug: string): readonly PendingJoin[] {
  const gate = useRoleGate(organizationSlug, "servers:add");
  const queryClient = useQueryClient();
  useEffect(() => {
    if (!gate.allowed) return;
    const recheck = () => void queryClient.refetchQueries({ queryKey: pendingJoinsKey(organizationSlug), stale: true }, { cancelRefetch: false });
    window.addEventListener("focus", recheck);
    return () => window.removeEventListener("focus", recheck);
  }, [gate.allowed, organizationSlug, queryClient]);
  const claimsLiveUntil = useQuery({ ...claimsLiveQueryOptions(organizationSlug), enabled: gate.allowed }).data;
  return useQuery({ ...pendingJoinsQueryOptions(organizationSlug, claimsLiveUntil), enabled: gate.allowed }).data ?? [];
}

export function JoiningRow({ pending }: { pending: PendingJoin }) {
  return (
    <div className={SERVER_ROW_GRID}>
      <span aria-hidden="true" className="size-2 animate-pulse rounded-full bg-info" />
      <span className="truncate font-medium">{pending.join.machine.name}</span>
      <span className="col-2 row-2 truncate text-muted-foreground @xl:col-auto @xl:row-auto">Approving</span>
      <span className="hidden @xl:block" />
      <span className="hidden @4xl:flex" />
      <span className="col-3 row-[1/span_2] text-right whitespace-nowrap text-info @xl:col-auto @xl:row-auto">Joining</span>
      <span aria-hidden="true" className="col-4 row-[1/span_2] size-4 @xl:col-auto @xl:row-auto" />
    </div>
  );
}

export function PendingJoins({ organizationSlug, joins }: { organizationSlug: string; joins: readonly PendingJoin[] }) {
  if (joins.length === 0) return null;
  return (
    <section aria-labelledby="pending-joins-heading" className="flex flex-col gap-2.5">
      <h2 id="pending-joins-heading" className="text-sm font-semibold">Waiting for approval</h2>
      <p className="text-sm text-muted-foreground">
        Approve a server only if you added it.
      </p>
      <ul className="flex flex-col divide-y rounded-lg border">
        {joins.map((pending) => <JoinApprovalRow key={pending.join.machine.id} organizationSlug={organizationSlug} pending={pending} />)}
      </ul>
    </section>
  );
}
