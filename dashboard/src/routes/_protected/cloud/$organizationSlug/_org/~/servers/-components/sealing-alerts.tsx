import { useEffect, useEffectEvent, useId, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useServerFn } from "@tanstack/react-start";
import { KeyRoundIcon, TriangleAlertIcon } from "lucide-react";
import { toast } from "sonner";
import { CopyButton } from "#/components/copy-button";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "#/components/ui/alert-dialog";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { CopyBlock } from "#/modules/machines/add-server/copy-block";
import type { Server } from "#/modules/machines/use-servers";
import { useRoleGate } from "#/modules/organization/members.queries";
import { awaitedSealingKey } from "#/modules/sealing/awaited-key";
import { readStartFreshFn, startFreshFn } from "#/modules/sealing/start-fresh.functions";
import { recoveryBackupQueryOptions } from "#/modules/sealing/start-fresh.queries";

type SealedValue = { readonly project: string; readonly environment: string; readonly service: string; readonly key: string };

/**
 * For owners and admins: the Cluster waits for a Sealing Key, so they recover it or start fresh; or a Server holds the
 * key but no recovery code backs it up yet.
 */
export function SealingAlerts({ organizationSlug, servers }: { organizationSlug: string; servers: readonly Server[] }) {
  const { allowed } = useRoleGate(organizationSlug, "servers:remove");
  if (!allowed) return null;
  if (awaitedSealingKey(servers.map(({ machine }) => machine.sealing)) !== null) {
    return <LockedAlert organizationSlug={organizationSlug} />;
  }
  const holders = servers.filter(({ machine }) => machine.sealing?.kind === "held");
  if (holders.length === 0) return null;
  const address = holders.find(({ machine }) => machine.publicIp !== null)?.machine.publicIp ?? "SERVER_IP";
  return <NoRecoveryCode organizationSlug={organizationSlug} address={address} />;
}

function LockedAlert({ organizationSlug }: { organizationSlug: string }) {
  const [open, setOpen] = useState(false);
  return (
    <Alert>
      <KeyRoundIcon />
      <AlertTitle>Sealed values are locked</AlertTitle>
      <AlertDescription>
        Run <code className="font-mono">sudo ployz recover</code> on a server with your recovery code.
      </AlertDescription>
      <AlertAction>
        <Button variant="outline" size="sm" onClick={() => setOpen(true)}>Start fresh</Button>
      </AlertAction>
      {open ? <StartFreshDialog organizationSlug={organizationSlug} onClose={() => setOpen(false)} /> : null}
    </Alert>
  );
}

function NoRecoveryCode({ organizationSlug, address }: { organizationSlug: string; address: string }) {
  const backup = useQuery(recoveryBackupQueryOptions(organizationSlug));
  if (backup.data?.backup !== false) return null;
  return (
    <Alert>
      <KeyRoundIcon />
      <AlertTitle>No recovery code yet</AlertTitle>
      <AlertDescription className="mt-1.5">
        <CopyBlock value={`ployz recovery rotate --connect ssh://root@${address}`} />
      </AlertDescription>
    </Alert>
  );
}

type Check =
  | { status: "checking" }
  | { status: "failed"; message: string }
  | { status: "ready"; name: string; awaits: boolean; values: readonly SealedValue[] }
  | { status: "done"; values: readonly SealedValue[] };

/** Types the Organization's name to forget its Sealing Key; the Sealed values to re-enter stay listed afterwards. */
function StartFreshDialog({ organizationSlug, onClose }: { organizationSlug: string; onClose: () => void }) {
  const inputId = useId();
  const queryClient = useQueryClient();
  const read = useServerFn(readStartFreshFn);
  const start = useServerFn(startFreshFn);
  const [check, setCheck] = useState<Check>({ status: "checking" });
  const [typed, setTyped] = useState("");
  const [pending, setPending] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const loadOnOpen = useEffectEvent(() => load());

  useEffect(() => {
    void loadOnOpen();
  }, []);

  async function load() {
    setCheck({ status: "checking" });
    try {
      const fresh = await read({ data: { organizationSlug } });
      setCheck({ status: "ready", name: fresh.name, awaits: fresh.awaits !== null, values: fresh.values });
    } catch (error) {
      setCheck({ status: "failed", message: toErrorMessage(error, "Couldn't check your servers. Try again.") });
    }
  }
  async function confirm() {
    if (check.status !== "ready" || !check.awaits || typed !== check.name || pending) return;
    setPending(true);
    setFailure(null);
    try {
      await start({ data: { organizationSlug, confirmation: typed } });
      void queryClient.invalidateQueries({ queryKey: ["sealing", organizationSlug] });
      toast.success("Started fresh.");
      if (check.values.length === 0) onClose();
      else setCheck({ status: "done", values: check.values });
    } catch (error) {
      setFailure(toErrorMessage(error, "Something went wrong. Try again."));
    } finally {
      setPending(false);
    }
  }

  if (check.status === "done") {
    return (
      <AlertDialog open onOpenChange={(open) => { if (!open) onClose(); }}>
        <AlertDialogContent className="sm:max-w-md">
          <AlertDialogHeader>
            <AlertDialogTitle>Re-enter these values</AlertDialogTitle>
          </AlertDialogHeader>
          <SealedValueList values={check.values} />
          <AlertDialogFooter>
            <AlertDialogAction type="button" onClick={onClose}>Done</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    );
  }

  const ready = check.status === "ready" && check.awaits;
  return (
    <AlertDialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <AlertDialogContent
        render={<form aria-busy={pending} onSubmit={(event) => { event.preventDefault(); void confirm(); }} />}
        className="sm:max-w-md"
      >
        <AlertDialogHeader>
          <AlertDialogTitle className="flex items-center gap-2">
            <TriangleAlertIcon className="size-4 text-destructive" />
            Start fresh?
          </AlertDialogTitle>
          <AlertDialogDescription>
            {check.status === "checking" ? "Checking your servers…"
              : check.status === "failed" ? null
              : !check.awaits ? "Your servers aren't waiting for recovery."
              : check.values.length === 0 ? "Your servers make a new key. Nothing needs re-entering."
              : <>Your servers make a new key. These values <span className="text-destructive">need re-entering</span>:</>}
          </AlertDialogDescription>
          {check.status === "failed" ? (
            <p role="alert" className="text-sm text-destructive">
              {check.message}{" "}
              <Button type="button" variant="link" className="h-auto p-0 text-destructive underline" onClick={() => void load()}>
                Retry
              </Button>
            </p>
          ) : null}
          {failure ? <p role="alert" className="text-sm text-destructive">{failure}</p> : null}
        </AlertDialogHeader>
        {ready && check.values.length > 0 ? <SealedValueList values={check.values} /> : null}
        {ready ? (
          <Field>
            <FieldLabel htmlFor={inputId} className="block w-full font-normal leading-relaxed">
              Type <strong className="font-mono font-medium break-all">{check.name}</strong>{" "}
              <CopyButton value={check.name} label={`Copy ${check.name}`} className="-my-1 align-middle" />{" "}
              to confirm
            </FieldLabel>
            <Input id={inputId} aria-label={`Type ${check.name} to confirm`} autoFocus autoComplete="off" spellCheck={false}
              placeholder={check.name} value={typed} onChange={(event) => setTyped(event.target.value)} />
          </Field>
        ) : null}
        <AlertDialogFooter>
          <AlertDialogCancel type="button" disabled={pending}>Cancel</AlertDialogCancel>
          <AlertDialogAction type="submit" variant="destructive" disabled={!ready || typed !== check.name || pending}>
            {pending ? <Spinner data-icon="inline-start" /> : null}
            {pending ? "Starting fresh" : "Start fresh"}
          </AlertDialogAction>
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
