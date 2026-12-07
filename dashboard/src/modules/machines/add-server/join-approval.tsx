import type { JoinApproval, Signed } from "@ployz/sdk";
import { passkeyJoinStep } from "@ployz/sdk/authority";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Button } from "#/components/ui/button";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { type OnlyPasskey, passkeyDeclined, problemOf, signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { approvePasskeyJoinServerFn, type pendingPasskeyJoinsServerFn } from "#/modules/machines/add-server/passkey-join.functions";
import { pendingJoinsKey } from "#/modules/machines/add-server/passkey-join.queries";

export type PendingJoin = Awaited<ReturnType<typeof pendingPasskeyJoinsServerFn>>[number];

/** How long a passkey's approval stays open, at most: the join's own window may end sooner. */
const APPROVAL_WINDOW_MS = 10 * 60_000;

/**
 * `join`, the Server's own draft, as the one step of a bundle the person's passkey answers. The bundle and step are
 * written here by the ployz-core code the Servers check them with, so the passkey signs what this page shows.
 */
async function answerJoin(join: JoinApproval, only?: OnlyPasskey, now = Date.now()): Promise<Signed> {
  const draft = passkeyJoinStep(join, crypto.randomUUID().replaceAll("-", ""), now, Math.min(join.expires_at, now + APPROVAL_WINDOW_MS));
  try {
    return { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow", only && [only]) };
  } catch (error) {
    throw passkeyDeclined(error);
  }
}

/**
 * Why this person can't approve `pending` here, or null when they can. A Server whose install command named a key takes
 * only that key's approval, and a join answered under any other is spent on a refusal.
 */
export function cannotApprove({ expected, credentialId, code }: PendingJoin): string | null {
  if (expected === null || credentialId !== null) return null;
  return expected.kind === "passkey"
    ? `This server trusts only passkey ${expected.code}, which isn't yours. Ask the person who added it to approve it.`
    : `This server trusts only device ${expected.code}. On that computer, run ployz device approve --join ${code}.`;
}

export function JoinApprovalRow({ organizationSlug, pending }: { organizationSlug: string; pending: PendingJoin }) {
  const { join, expected, credentialId, code } = pending;
  const queryClient = useQueryClient();
  const only = credentialId === null || expected === null ? undefined : { credentialId, code: expected.code };
  const approve = useMutation({
    mutationFn: async () => approvePasskeyJoinServerFn({ data: { organizationSlug, approval: JSON.stringify(await answerJoin(join, only)) } }),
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
        {approve.isError ? <ProblemAlert problem={problemOf(approve.error, (error) => error.message)} organizationSlug={organizationSlug} from="join" /> : null}
        {approve.isSuccess || refused !== null ? null : (
          <Button variant="outline" disabled={approve.isPending} onClick={() => approve.mutate()}>
            {approve.isPending ? "Authenticating…" : "Approve"}
          </Button>
        )}
      </span>
    </li>
  );
}
