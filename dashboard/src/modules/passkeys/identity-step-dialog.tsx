import { useParams } from "@tanstack/react-router";
import { useEffect, useState, useSyncExternalStore } from "react";
import { AlertDialog, AlertDialogContent, AlertDialogDescription, AlertDialogHeader, AlertDialogTitle } from "#/components/ui/alert-dialog";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { hostIdentityStep, identityAsk, type IdentityAsk } from "./identity-step";
import { SecurityHint } from "./passkey-problem";
import { useBrowserSession, useSessionOwner } from "./use-browser-session";
import type { Problem } from "./passkey-trouble";

export function IdentityStep() {
  useEffect(hostIdentityStep, []);
  useBrowserSession(useSessionOwner(useParams({ strict: false }).organizationSlug));
  const ask = useSyncExternalStore(identityAsk.subscribe, identityAsk.current, () => null);
  return ask === null ? null : <IdentityCard ask={ask} />;
}

function IdentityCard({ ask }: { ask: IdentityAsk }) {
  const { organizationSlug } = useParams({ strict: false });
  const [waiting, setWaiting] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);

  async function use() {
    setWaiting(true);
    setProblem(null);
    const again = await ask.attempt();
    if (again === null) return;
    setProblem(again);
    setWaiting(false);
  }

  return (
    <AlertDialog open onOpenChange={(open) => { if (!open && !waiting) ask.cancel(); }}>
      <AlertDialogContent size="sm">
        <AlertDialogHeader>
          <AlertDialogTitle>Verify your identity</AlertDialogTitle>
          <AlertDialogDescription>Use your passkey to continue</AlertDialogDescription>
        </AlertDialogHeader>
        {problem === null ? null : (
          <div role="alert" className="flex flex-col gap-0.5">
            <p className="text-sm text-destructive">{problem.message}</p>
            {problem.passkey === undefined || organizationSlug === undefined ? null : <SecurityHint passkey={problem.passkey} organizationSlug={organizationSlug} from="approval" />}
          </div>
        )}
        <div className="flex flex-col gap-2">
          <Button disabled={waiting} onClick={() => void use()}>
            {waiting ? <Spinner data-icon="inline-start" /> : null}
            Use passkey
          </Button>
          <Button variant="outline" disabled={waiting} onClick={ask.cancel}>Cancel</Button>
        </div>
      </AlertDialogContent>
    </AlertDialog>
  );
}
