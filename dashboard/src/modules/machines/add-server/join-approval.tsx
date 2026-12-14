import type { JoinApproval, Signed } from "@ployz/sdk";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useRef } from "react";
import { toErrorMessage } from "#/lib/error-message";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { ANSWER_KEPT_MS, keptAnswer, serverDistrust, type Kept } from "#/modules/passkeys/kept-answer";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { approve } from "#/modules/passkeys/browser-session";
import { type OnlyPasskey, PasskeyDeclined, problemOf } from "#/modules/passkeys/passkey-statement";
import { approvePasskeyJoinServerFn } from "#/modules/machines/add-server/passkey-join.functions";
import { cannotApprove, type PendingJoin } from "#/modules/machines/add-server/join-refusal";
import { pendingJoinsKey } from "#/modules/machines/add-server/passkey-join.queries";

const APPROVAL_WINDOW_MS = 10 * 60_000;

/**
 * `join`, the Server's own draft, as the one step of a bundle the person's passkey answers. The bundle and step are
 * written here by the ployz-core code the Servers check them with, so the passkey signs what this page shows.
 */
async function answerJoin(join: JoinApproval, only?: OnlyPasskey, now = Date.now()): Promise<Signed> {
  const { passkeyJoinStep } = await import("@ployz/sdk/authority");
  const draft = passkeyJoinStep(join, crypto.randomUUID().replaceAll("-", ""), now, Math.min(join.expires_at, now + APPROVAL_WINDOW_MS));
  const { answer } = await approve({
    owner: null, cluster: join.cluster, purpose: "workflow", signers: "passkey", passkeys: only && [only],
    answer: async (_, sign) => ({ body: draft.step, signatures: [], proposal: await sign(draft.bundle) }),
  });
  return answer;
}

export function JoinApprovalRow({ organizationSlug, pending }: { organizationSlug: string; pending: PendingJoin }) {
  return (
    <li className="flex flex-wrap items-center gap-3 px-3 py-2.5 text-sm">
      <span className="font-medium">{pending.join.machine.name}</span>
      <span className="font-mono text-xs text-muted-foreground">Join code {pending.code}</span>
      <JoinApprovalAction organizationSlug={organizationSlug} pending={pending} />
    </li>
  );
}

export function JoinApprovalAction({ organizationSlug, pending }: { organizationSlug: string; pending: PendingJoin }) {
  const { join, expected, credentialId } = pending;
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
    <span className="ml-auto flex items-center gap-3">
      {refused === null ? null : <span className="text-muted-foreground">{refused}</span>}
      {approve.isSuccess ? <span className="text-muted-foreground">Approved. Enroll it again.</span> : null}
      {approve.isError ? <ProblemAlert problem={problemOf(approve.error, (error) => toErrorMessage(error, "Something went wrong. Try again."))} organizationSlug={organizationSlug} from="join" /> : null}
      {approve.isSuccess || refused !== null ? null : (
        <Button disabled={approve.isPending} onClick={() => approve.mutate()}>
          {approve.isPending ? <Spinner data-icon="inline-start" /> : null}
          Approve
        </Button>
      )}
    </span>
  );
}
