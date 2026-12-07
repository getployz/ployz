import type { JoinApproval, Signed } from "@ployz/sdk";
import { passkeyJoinStep } from "@ployz/sdk/authority";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { toErrorMessage } from "#/lib/error-message";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { ANSWER_KEPT_MS, keptAnswer, serverDistrust, type Kept } from "#/modules/passkeys/kept-answer";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { type OnlyPasskey, PasskeyDeclined, passkeyDeclined, problemOf, signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { useRoleGate } from "#/modules/organization/members.queries";
import { approvePasskeyJoinServerFn, pendingPasskeyJoinsServerFn } from "#/modules/machines/add-server/passkey-join.functions";
import { claimsLiveQueryOptions, pendingJoinsKey, pendingJoinsQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";
import { SERVER_ROW_GRID } from "./server-row";

/** How long a passkey's approval stays open, at most: the join's own window may end sooner. */
const APPROVAL_WINDOW_MS = 10 * 60_000;

type Pending = Awaited<ReturnType<typeof pendingPasskeyJoinsServerFn>>[number];

/**
 * `join`, the Server's own draft, as the one step of a bundle the person's passkey answers. The bundle and step are
 * written here by the ployz-core code the Servers check them with, so the passkey signs what this page shows.
 */
export async function answerJoin(join: JoinApproval, only?: OnlyPasskey, now = Date.now()): Promise<Signed> {
  const draft = passkeyJoinStep(join, crypto.randomUUID().replaceAll("-", ""), now, Math.min(join.expires_at, now + APPROVAL_WINDOW_MS));
  try {
    return { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow", only && [only]) };
  } catch (error) {
    throw passkeyDeclined(error);
  }
}

export function usePendingJoins(organizationSlug: string): readonly Pending[] {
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

export function JoiningRow({ pending }: { pending: Pending }) {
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

export function PendingJoins({ organizationSlug, joins }: { organizationSlug: string; joins: readonly Pending[] }) {
  if (joins.length === 0) return null;
  return (
    <section aria-labelledby="pending-joins-heading" className="flex flex-col gap-2.5">
      <h2 id="pending-joins-heading" className="text-sm font-semibold">Waiting for approval</h2>
      <p className="text-sm text-muted-foreground">
        Approve a server only if you added it.
      </p>
      <ul className="flex flex-col divide-y rounded-lg border">
        {joins.map((pending) => <PendingJoin key={pending.join.machine.id} organizationSlug={organizationSlug} pending={pending} />)}
      </ul>
    </section>
  );
}

/**
 * Why this person can't approve `pending` here, or null when they can. A Server whose install command named a key takes
 * only that key's approval, and a join answered under any other is spent on a refusal.
 */
export function cannotApprove({ expected, credentialId, code }: Pending): string | null {
  if (expected === null || credentialId !== null) return null;
  return expected.kind === "passkey"
    ? `This server trusts only passkey ${expected.code}, which isn't yours. Ask the person who added it to approve it.`
    : `This server trusts only device ${expected.code}. On that computer, run ployz device approve --join ${code}.`;
}

function PendingJoin({ organizationSlug, pending }: { organizationSlug: string; pending: Pending }) {
  const { join, expected, credentialId, code } = pending;
  const queryClient = useQueryClient();
  const only = credentialId === null || expected === null ? undefined : { credentialId, code: expected.code };
  const approved = useRef<Kept<string> | null>(null);
  const approve = useMutation({
    mutationFn: async () => {
      const now = Date.now();
      approved.current = await keptAnswer(approved.current, JSON.stringify(join), async () => JSON.stringify(await answerJoin(join, only, now)),
        Math.min(join.expires_at, now + ANSWER_KEPT_MS));
      return approvePasskeyJoinServerFn({ data: { organizationSlug, approval: approved.current.answer } }).catch((error) => { throw serverDistrust(error); });
    },
    onError: (error) => {
      if (error instanceof PasskeyDeclined) approved.current = null;
    },
    onSuccess: () => queryClient.invalidateQueries({ queryKey: pendingJoinsKey(organizationSlug) }),
  });
  const refused = cannotApprove(pending);
  return (
    <li className="flex flex-wrap items-center gap-3 px-3 py-2.5 text-sm">
      <span className="font-medium">{join.machine.name}</span>
      <span className="font-mono text-xs text-muted-foreground">Join code {code}</span>
      <span className="ml-auto flex items-center gap-3">
        {refused === null ? null : <span className="text-muted-foreground">{refused}</span>}
        {approve.isSuccess ? <span className="text-muted-foreground">Approved. Enroll it again.</span> : null}
        {approve.isError ? <ProblemAlert problem={problemOf(approve.error, (error) => toErrorMessage(error, "Something went wrong. Try again."))} organizationSlug={organizationSlug} from="join" /> : null}
        {approve.isSuccess || refused !== null ? null : (
          <Button variant="outline" disabled={approve.isPending} onClick={() => approve.mutate()}>
            {approve.isPending ? <Spinner data-icon="inline-start" /> : null}
            Approve
          </Button>
        )}
      </span>
    </li>
  );
}
