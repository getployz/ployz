import { useEffect, useEffectEvent, useState } from "react";
import { KeyRoundIcon } from "lucide-react";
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
import { toErrorMessage } from "#/lib/error-message";
import { CopyBlock } from "#/modules/machines/add-server/copy-block";

type SealedValue = { readonly project: string; readonly environment: string; readonly service: string; readonly key: string };
type StartFresh = { readonly values: readonly SealedValue[]; readonly sealingKey: string | null };

type Check =
  | { status: "checking" }
  | { status: "failed"; message: string }
  | ({ status: "ready" } & StartFresh);

/** The line that founds a new installation in place of the one whose servers wait for `sealingKey`. */
const startOverCommand = (sealingKey: string) => `ployz server add --command --reset --abandon-sealing-key ${sealingKey}`;

/** Read-only guidance to found a new installation that abandons `awaited`, the key every waiting server names. */
export function StartOverDialog({ organizationSlug, awaited, read, onClose }: {
  organizationSlug: string;
  awaited: string;
  read: (organizationSlug: string) => Promise<StartFresh>;
  onClose: () => void;
}) {
  const [check, setCheck] = useState<Check>({ status: "checking" });
  const loadOnOpen = useEffectEvent(() => load());

  useEffect(() => {
    void loadOnOpen();
  }, []);

  async function load() {
    setCheck({ status: "checking" });
    try {
      setCheck({ status: "ready", ...(await read(organizationSlug)) });
    } catch (error) {
      setCheck({ status: "failed", message: toErrorMessage(error, "Couldn't check what starting over loses. Try again.") });
    }
  }

  // Only the key Cloud records and every waiting server names may be abandoned; anything else is refused at claim.
  const matched = check.status === "ready" && check.sealingKey === awaited ? check : null;
  return (
    <AlertDialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <AlertDialogContent className="sm:max-w-lg">
        <AlertDialogHeader>
          <AlertDialogTitle>Start over with a new key</AlertDialogTitle>
          <AlertDialogDescription>
            {check.status === "checking" ? "Checking what starting over loses…"
              : check.status === "failed" ? null
              : matched === null
                ? <>Your servers wait for a key Ployz Cloud doesn't record, so it can't show a safe way to start over.
                  Recover with your recovery code, a passkey or a computer that holds a copy.</>
                : <>Recover first if you can, with your recovery code, a passkey or a computer that holds a copy. Starting over
                  sets up a new installation with a new key, and the old key can't come back to it.</>}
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
        {matched === null ? null : <StartOverSteps values={matched.values} sealingKey={awaited} />}
        <AlertDialogFooter>
          <AlertDialogCancel type="button">Close</AlertDialogCancel>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

function StartOverSteps({ values, sealingKey }: { values: readonly SealedValue[]; sealingKey: string }) {
  return (
    <div className="flex min-w-0 flex-col gap-4 text-sm">
      <section className="flex flex-col gap-2">
        <h3 className="font-medium">What you lose</h3>
        <ul className="flex list-disc flex-col gap-1 pl-5 text-muted-foreground">
          <li>{values.length === 0 ? "Nothing is sealed right now."
            : "These sealed values won't open on the new installation. Keep this list to set each one again."}</li>
          <li>When the new server finishes enrollment with a different key and a new backup, Ployz Cloud removes the old
            key's backup and recovery copies. Your old code opens only the old key.</li>
          <li>Backups already in your backup buckets stay there, and the new installation can't restore them. They still open
            with your old recovery code for anyone who also has the bucket's keys.</li>
        </ul>
        {values.length === 0 ? null : <SealedValueList values={values} />}
      </section>
      <section className="flex flex-col gap-2">
        <h3 className="font-medium">Start over</h3>
        <ol className="flex list-decimal flex-col gap-2 pl-5">
          <li className="flex flex-col gap-2">
            Copy this command before you forget your servers.
            <CopyBlock value={startOverCommand(sealingKey)} />
          </li>
          <li>Stop Ployz on each old server, then forget the servers. Forgetting a server leaves its containers running.</li>
          <li>Run the command on your computer, then run the line it prints on a new server. Save the new recovery code.</li>
        </ol>
      </section>
    </div>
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
