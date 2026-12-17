import { useEffect, useEffectEvent, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useServerFn } from "@tanstack/react-start";
import { KeyRoundIcon } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "#/components/ui/alert-dialog";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import type { Server } from "#/modules/machines/use-servers";
import { useRoleGate } from "#/modules/organization/members.queries";
import { awaitedSealingKey } from "#/modules/sealing/awaited-key";
import { readStartFreshFn } from "#/modules/sealing/start-fresh.functions";
import { PasskeyDeclined } from "#/modules/passkeys/passkey-statement";
import { CopyUnopenable } from "#/modules/sealing/seal-error";
import { recoveryQueryOptions, type Recovery } from "#/modules/sealing/recovery-copy.queries";
import { recoverWithPasskeyCopy } from "#/modules/sealing/use-passkey-copy";

type SealedValue = { readonly project: string; readonly environment: string; readonly service: string; readonly key: string };

export function SealingAlerts({ organizationSlug, servers }: { organizationSlug: string; servers: readonly Server[] }) {
  const { allowed } = useRoleGate(organizationSlug, "servers:remove");
  const [starting, setStarting] = useState(false);
  if (!allowed) return null;
  if (awaitedSealingKey(servers.map(({ machine }) => machine.sealing)) === null) return null;
  const dialog = starting ? <StartOverDialog organizationSlug={organizationSlug} onClose={() => setStarting(false)} /> : null;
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

type Check =
  | { status: "checking" }
  | { status: "failed"; message: string }
  | { status: "ready"; values: readonly SealedValue[] };

function StartOverDialog({ organizationSlug, onClose }: { organizationSlug: string; onClose: () => void }) {
  const read = useServerFn(readStartFreshFn);
  const [check, setCheck] = useState<Check>({ status: "checking" });
  const loadOnOpen = useEffectEvent(() => load());

  useEffect(() => {
    void loadOnOpen();
  }, []);

  async function load() {
    setCheck({ status: "checking" });
    try {
      setCheck({ status: "ready", values: (await read({ data: { organizationSlug } })).values });
    } catch (error) {
      setCheck({ status: "failed", message: toErrorMessage(error, "Couldn't list your sealed values. Try again.") });
    }
  }

  return (
    <AlertDialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <AlertDialogContent className="sm:max-w-md">
        <AlertDialogHeader>
          <AlertDialogTitle>Start over with a new key</AlertDialogTitle>
          <AlertDialogDescription>
            {check.status === "checking" ? "Checking your sealed values…"
              : check.status === "failed" ? null
              : check.values.length === 0
                ? <>Nothing is sealed, so you can start over. Stop Ployz on each server, forget your servers, then add one
                  again with <code className="font-mono">ployz server add --command --reset</code>. It makes a new key and prints a
                  new recovery code.</>
                : <>Without your recovery code or a copy on a passkey or computer, no one can open these values, Ployz included.
                  While they stay sealed, every server you add waits for the old key, so Ployz can't start over with a new one.
                  Keep this list to set each value again.</>}
          </AlertDialogDescription>
          {check.status === "failed" ? (
            <p role="alert" className="text-sm text-destructive">
              {check.message}{" "}
              <Button type="button" variant="link" className="h-auto p-0 text-destructive underline" onClick={() => void load()}>
                Retry
              </Button>
            </p>
          ) : null}
        </AlertDialogHeader>
        {check.status === "ready" && check.values.length > 0 ? <SealedValueList values={check.values} /> : null}
        <AlertDialogFooter>
          <AlertDialogCancel type="button">Close</AlertDialogCancel>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

function SealedValueList({ values }: { values: readonly SealedValue[] }) {
  return (
    <ul className="flex max-h-72 flex-col gap-2.5 overflow-y-auto rounded-lg border p-3">
      {values.map(({ project, environment, service, key }) => (
        <li key={`${project}\0${environment}\0${service}\0${key}`} className="flex items-center gap-3 text-sm">
          <KeyRoundIcon className="size-4 text-muted-foreground" />
          <span className="min-w-0 flex-1 truncate text-muted-foreground">{project} / {environment} / {service}</span>
          <span className="font-mono">{key}</span>
        </li>
      ))}
    </ul>
  );
}
