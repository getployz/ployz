import type { Signed } from "@ployz/sdk";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { KeyRoundIcon } from "lucide-react";
import { useRef, useState } from "react";
import { toast } from "sonner";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { RelativeTime } from "#/components/relative-time";
import { Button } from "#/components/ui/button";
import { toErrorMessage } from "#/lib/error-message";
import { refusal } from "#/lib/refusal";
import { keptAnswer, type Kept } from "#/modules/passkeys/kept-answer";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { approve } from "#/modules/passkeys/browser-session";
import { type OnlyPasskey, PasskeyDeclined, passkeyDeclined, problemOf } from "#/modules/passkeys/passkey-statement";
import { markUntrusted, type Problem, refusalProblem } from "#/modules/passkeys/passkey-trouble";
import { trustMemberPasskeyServerFn } from "#/modules/passkeys/passkeys.functions";
import { SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { useMemberGate } from "#/modules/organization/members.queries";
import { type TrustAsk, type TrustAsksView, trustAsksQueryOptions } from "#/modules/passkeys/passkeys.queries";

const APPROVAL_WINDOW_MS = 10 * 60_000;

type Terms = NonNullable<TrustAsksView["terms"]>;

async function approvePasskey(ask: TrustAsk, terms: Terms, approvers: readonly OnlyPasskey[]): Promise<Signed> {
  const { passkeyPasskeyStep } = await import("@ployz/sdk/authority");
  const now = Date.now();
  const draft = passkeyPasskeyStep({
    cluster: terms.cluster, passkey: ask.passkey, members: terms.members,
    operation: crypto.randomUUID().replaceAll("-", ""), issued_at: now, expires_at: now + APPROVAL_WINDOW_MS,
  });
  const { answer } = await approve({
    owner: null, cluster: terms.cluster, purpose: "workflow", signers: "passkey", passkeys: approvers,
    answer: async (_, sign) => ({ body: draft.step, signatures: [], proposal: await sign(draft.bundle) }),
  });
  return answer;
}

export function TrustAsksSection({ organizationSlug }: { organizationSlug: string }) {
  const gate = useMemberGate(organizationSlug, "servers:shell");
  const { data } = useQuery({ ...trustAsksQueryOptions(organizationSlug), enabled: gate.allowed });
  if (!gate.allowed || data === undefined || data.asks.length === 0) return null;
  return (
    <SettingsSection
      id="trust-asks"
      title="Waiting for trust"
      description={data.approvers.length === 0 ? "Your servers don't trust any of your passkeys yet." : undefined}
    >
      <SettingsList label="Waiting for trust">
        {data.asks.map((ask) => (
          <TrustAskRow
            key={`${ask.userId}:${ask.code}`}
            organizationSlug={organizationSlug}
            ask={ask}
            terms={data.terms}
            approvers={data.approvers}
          />
        ))}
      </SettingsList>
    </SettingsSection>
  );
}

function TrustAskRow({ organizationSlug, ask, terms, approvers }: {
  organizationSlug: string;
  ask: TrustAsk;
  terms: Terms | null;
  approvers: readonly OnlyPasskey[];
}) {
  const queryClient = useQueryClient();
  const [open, setOpen] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const approved = useRef<Kept<string> | null>(null);

  async function trust() {
    if (terms === null || approvers.length === 0) return;
    setProblem(null);
    try {
      approved.current = await keptAnswer(approved.current, `${ask.code}:${terms.members.map(({ id }) => id).join(",")}`,
        async () => JSON.stringify(await approvePasskey(ask, terms, approvers).catch((error) => { throw passkeyDeclined(error); })));
      const { refused, done, waiting } = await trustMemberPasskeyServerFn({ data: { organizationSlug, userId: ask.userId, code: ask.code, step: approved.current.answer } });
      await queryClient.invalidateQueries({ queryKey: trustAsksQueryOptions(organizationSlug).queryKey });
      const [first] = refused;
      if (first !== undefined) {
        approved.current = null;
        setProblem(refusalProblem(markUntrusted(refusal("forbidden", `${first.server} didn't take it: ${first.reason}`))));
        return;
      }
      if (!done) {
        approved.current = null;
        setProblem({ message: waiting.length > 0
          ? `Not trusted on ${waiting.join(", ")} yet. Try again once ${waiting.length === 1 ? "it's" : "they're"} back.`
          : "Couldn't check every server. Try again." });
        return;
      }
      approved.current = null;
      setOpen(false);
      toast(`${ask.name}'s passkey is trusted`);
    } catch (error) {
      if (error instanceof PasskeyDeclined) approved.current = null;
      setProblem(problemOf(error, (failed) => toErrorMessage(failed, "Couldn't trust it. Try again.")));
    }
  }

  return (
    <SettingsListItem
      media={<KeyRoundIcon />}
      label={ask.name}
      hint={<><span className="font-mono">{ask.checkCode}</span> · Asked <RelativeTime date={new Date(ask.askedAt)} /></>}
      commit="none"
      actions={<Button variant="outline" size="sm" disabled={terms === null || approvers.length === 0} onClick={() => { setProblem(null); setOpen(true); }}>Trust</Button>}
    >
      <ConfirmDialog
        open={open}
        onOpenChange={setOpen}
        title={`Trust ${ask.name}'s passkey?`}
        description={<>{ask.name} can then deploy and approve changes on your servers. <span className="font-mono">{ask.checkCode}</span></>}
        failure={problem === null ? null : <ProblemAlert problem={problem} organizationSlug={organizationSlug} from="device" />}
        actionLabel="Trust"
        pendingLabel="Trusting…"
        onConfirm={trust}
      />
    </SettingsListItem>
  );
}
