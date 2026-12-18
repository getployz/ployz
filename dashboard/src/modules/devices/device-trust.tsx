import type { Signed } from "@ployz/sdk";
import { passkeyDeviceStep } from "@ployz/sdk/authority";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useMemo, useRef } from "react";
import { toErrorMessage } from "#/lib/error-message";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { approveDeviceServerFn } from "#/modules/devices/device-approval.functions";
import { deviceApprovalQueryOptions } from "#/modules/devices/device-approval.queries";
import type { DeviceMember } from "#/modules/devices/tables";
import { keptAnswer, type Kept } from "#/modules/passkeys/kept-answer";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { approve } from "#/modules/passkeys/browser-session";
import { PasskeyDeclined, passkeyDeclined, problemOf } from "#/modules/passkeys/passkey-statement";
import { passkeysQueryOptions, trustedEverywhere } from "#/modules/passkeys/passkeys.queries";

/** How long a passkey's approval of a Device stays open on the Servers, as Cloud keeps it. */
const APPROVAL_WINDOW_MS = 10 * 60_000;

type Terms = { readonly cluster: string; readonly members: readonly DeviceMember[] };

const draftOf = (key: string, terms: Terms, now: number) => passkeyDeviceStep({
  cluster: terms.cluster, key, members: terms.members,
  operation: crypto.randomUUID().replaceAll("-", ""), issued_at: now, expires_at: now + APPROVAL_WINDOW_MS,
});

/**
 * Trusting the Device `key` on the Servers `terms` names, as the one step of a bundle the person's passkey answers. The
 * step is written here by the ployz-core code the Servers check it with, so the passkey signs the Device whose code this
 * page shows.
 */
async function approveDevice(key: string, terms: Terms): Promise<Signed> {
  const draft = draftOf(key, terms, Date.now());
  const { answer } = await approve({
    owner: null, cluster: terms.cluster, purpose: "workflow", signers: "passkey",
    answer: async (_, sign) => ({ body: draft.step, signatures: [], proposal: await sign(draft.bundle) }),
  });
  return answer;
}

/** The computer that signed in, approved on the Organization's Servers with this person's passkey. */
export function DeviceTrust({ organizationSlug, code }: { organizationSlug: string; code: string }) {
  const request = useQuery(deviceApprovalQueryOptions(organizationSlug, code));
  const pending = request.data?.kind === "request" ? request.data : request.data === undefined ? undefined : null;
  const keys = useQuery(passkeysQueryOptions(organizationSlug));
  const untrusted = keys.data !== undefined && keys.data.observed && keys.data.passkeys.length > 0 && !keys.data.passkeys.some(trustedEverywhere);
  const shown = useMemo(
    () => (pending?.terms ? draftOf(pending.key, pending.terms, Date.now()).code : null),
    [pending?.key, pending?.terms],
  );
  const approved = useRef<Kept<string> | null>(null);
  const queryClient = useQueryClient();
  const approve = useMutation({
    mutationFn: async () => {
      const terms = pending?.terms;
      if (!pending || !terms) return;
      approved.current = await keptAnswer(approved.current, JSON.stringify([pending.key, terms]),
        async () => JSON.stringify(await approveDevice(pending.key, terms).catch((error) => { throw passkeyDeclined(error); })));
      await approveDeviceServerFn({ data: { organizationSlug, code, key: pending.key, approval: approved.current.answer } });
      approved.current = null;
      await queryClient.invalidateQueries({ queryKey: deviceApprovalQueryOptions(organizationSlug, code).queryKey });
    },
    onError: (error) => {
      if (error instanceof PasskeyDeclined) approved.current = null;
    },
  });

  if (request.isError) return <Done title="Couldn't read this computer's request" detail="Run ployz login again." />;
  if (request.data?.kind === "no_access") return <Done title="Your terminal is signed in" detail="Approving a computer on your servers needs an owner or admin." />;
  if (pending === undefined || pending === null) {
    return (
      <div className="flex flex-col items-center gap-2 text-center">
        <Spinner />
        <p className="text-sm text-muted-foreground">Waiting for your terminal…</p>
      </div>
    );
  }
  if (pending.terms === null) return <Done title="Your terminal is signed in" detail="You have no servers yet, so there's nothing to approve." />;
  if (pending.terms.members.length === 0) return <Done title="Your terminal is signed in" detail="This computer is already approved on your servers." />;
  if (pending.approved) return <Done title="Computer approved" detail="Return to your terminal to finish." />;
  const refusal = pending.refusal;

  return (
    <div className="flex flex-col items-center gap-6 text-center">
      <div className="flex flex-col gap-1">
        <h1 className="text-2xl font-semibold">Approve this computer</h1>
        <p className="text-sm text-muted-foreground">
          It gets full access to {pending.terms.members.length === 1 ? "your server" : `your ${pending.terms.members.length} servers`}. Approve only if your terminal shows this code.
        </p>
      </div>
      <p className="font-mono text-2xl tracking-widest">{shown}</p>
      <Button className="w-full" disabled={approve.isPending || untrusted} onClick={() => approve.mutate()}>
        {approve.isPending ? <Spinner data-icon="inline-start" /> : null}
        Approve
      </Button>
      {approve.isError
        ? <ProblemAlert problem={problemOf(approve.error, (error) => toErrorMessage(error, "Something went wrong. Try again."))} organizationSlug={organizationSlug} from="device" />
        : refusal !== null && !approve.isPending
          ? <ProblemAlert problem={{ message: `${serversOf(refusal.servers)} doesn't trust the passkey you used. Use another, or trust this one.`, passkey: "untrusted" }} untrustedPasskey={refusal.passkey} organizationSlug={organizationSlug} from="device" />
          : untrusted
            ? <ProblemAlert problem={{ message: "Your servers don't trust your passkey yet.", passkey: "untrusted" }} organizationSlug={organizationSlug} from="device" />
            : null}
    </div>
  );
}

const serversOf = (servers: readonly string[]) => servers.length === 1 ? servers[0] : `${servers.length} of your servers`;

function Done({ title, detail }: { title: string; detail: string }) {
  return (
    <div className="flex flex-col items-center gap-2 text-center">
      <h1 className="text-2xl font-semibold">{title}</h1>
      <p className="text-sm text-muted-foreground">{detail}</p>
    </div>
  );
}
