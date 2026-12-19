import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useServerFn } from "@tanstack/react-start";
import { KeyRoundIcon } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import type { Server } from "#/modules/machines/use-servers";
import { useRoleGate } from "#/modules/organization/members.queries";
import { awaitedSealingKey } from "#/modules/sealing/awaited-key";
import { readStartFreshFn } from "#/modules/sealing/start-fresh.functions";
import { StartOverDialog } from "#/modules/sealing/start-fresh-dialog";
import { PasskeyDeclined } from "#/modules/passkeys/passkey-statement";
import { CopyUnopenable } from "#/modules/sealing/seal-error";
import { keyHoldersQueryOptions, recoveryQueryOptions, type Recovery } from "#/modules/sealing/recovery-copy.queries";
import { recoverWithPasskeyCopy } from "#/modules/sealing/use-passkey-copy";

export function SealingAlerts({ organizationSlug, servers }: { organizationSlug: string; servers: readonly Server[] }) {
  const { allowed } = useRoleGate(organizationSlug, "servers:remove");
  const [starting, setStarting] = useState(false);
  const readStartFresh = useServerFn(readStartFreshFn);
  const read = (slug: string) => readStartFresh({ data: { organizationSlug: slug } });
  if (!allowed) return null;
  const awaited = awaitedSealingKey(servers.map(({ machine }) => machine.sealing));
  if (awaited === null) return null;
  const dialog = starting
    ? <StartOverDialog organizationSlug={organizationSlug} awaited={awaited} read={read} onClose={() => setStarting(false)} />
    : null;
  return <><LockedAlert organizationSlug={organizationSlug} onStart={() => setStarting(true)} />{dialog}</>;
}

function LockedAlert({ organizationSlug, onStart }: { organizationSlug: string; onStart: () => void }) {
  const recovery = useQuery(recoveryQueryOptions(organizationSlug)).data;
  const passkey = recovery != null && recovery.copies.length > 0 ? recovery : null;
  return (
    <Alert>
      <KeyRoundIcon />
      <AlertTitle>Sealed values are locked</AlertTitle>
      <AlertDescription>
        {passkey === null && recovery?.device === true
          ? <>Run <code className="font-mono">ployz recover --connect ssh://USER@HOST</code> on your computer.</>
          : <>{passkey === null ? "Run " : "Recover with your passkey, or run "}
            <code className="font-mono">sudo ployz recover</code> on a server with your recovery code.</>}
      </AlertDescription>
      <AlertAction className="flex gap-2">
        <Button variant="outline" size="sm" onClick={onStart}>Start over</Button>
        {passkey === null ? null : <RecoverButton organizationSlug={organizationSlug} recovery={passkey} />}
      </AlertAction>
    </Alert>
  );
}

function RecoverButton({ organizationSlug, recovery }: { organizationSlug: string; recovery: Recovery }) {
  const queryClient = useQueryClient();
  const [pending, setPending] = useState(false);
  async function recover(available: Recovery) {
    setPending(true);
    try {
      await recoverWithPasskeyCopy(organizationSlug, available);
      void queryClient.invalidateQueries({ queryKey: ["sealing", organizationSlug] });
      toast.success("Recovered.");
    } catch (error) {
      toast.error(error instanceof PasskeyDeclined || error instanceof CopyUnopenable ? error.message
        : error instanceof Error && error.name === "NotAllowedError" ? "Your passkey didn't answer. Try again."
        : toErrorMessage(error, "Couldn't recover. Try again."));
    } finally {
      setPending(false);
    }
  }
  return (
    <Button size="sm" disabled={pending} onClick={() => void recover(recovery)}>
      {pending ? <Spinner data-icon="inline-start" /> : null}
      Recover
    </Button>
  );
}

const counted = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;

/** How many Servers and copies hold the Sealing Key, so a person sees a copy appear. */
export function KeyHolderCount({ organizationSlug }: { organizationSlug: string }) {
  const holders = useQuery(keyHoldersQueryOptions(organizationSlug)).data;
  if (holders == null) return null;
  return (
    <p className="text-sm text-muted-foreground">
      Sealing Key held by {counted(holders.servers, "server", "servers")} and {holders.copies === 0 ? "no copies" : counted(holders.copies, "copy", "copies")}.
    </p>
  );
}
