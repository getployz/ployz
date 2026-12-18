import { useState } from "react";
import type { EnvironmentRef, RestoreListing } from "@ployz/sdk";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import type { RoleGate } from "#/modules/organization/members.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { volumeProblem } from "#/modules/volumes/approval";
import { useRestoreProgress } from "#/modules/volumes/volumes.queries";
import { useBackupRestoreRetry } from "./backups.queries";

export function BackupRestorePending({ organizationSlug, environment, volumeId, restore, from, namespace, gate }: {
  organizationSlug: string;
  environment: EnvironmentRef;
  volumeId: string;
  restore: RestoreListing;
  from: string;
  namespace: string | null;
  gate: RoleGate;
}) {
  const progress = useRestoreProgress(organizationSlug, volumeId);
  const retry = useBackupRestoreRetry(organizationSlug, environment)(volumeId, restore, namespace);
  const [problem, setProblem] = useState<Problem | null>(null);
  if (progress.running) {
    return <Alert>
      <Spinner aria-hidden />
      <AlertTitle>Restoring from {from}</AlertTitle>
      <AlertDescription>A deploy waits until it lands.</AlertDescription>
    </Alert>;
  }
  const { failed } = progress;
  const shown = problem ?? (failed === null ? null : volumeProblem(failed.error, "Your servers didn't answer."));
  const label = failed === null ? "Restore" : "Try again";
  const start = () => {
    if (retry === null) return;
    setProblem(null);
    retry().catch((refused: Error) => setProblem(volumeProblem(refused, "Your servers didn't answer.")));
  };
  return <Alert>
    <AlertTitle>Not restored yet</AlertTitle>
    <AlertDescription>
      From {from}. A deploy waits until it lands.
      {shown === null ? null : <ProblemAlert problem={shown} organizationSlug={organizationSlug} from="volume" />}
    </AlertDescription>
    {retry === null || !gate.allowed ? null : <AlertAction>
      <Button variant="outline" size="sm" onClick={start}>{label}</Button>
    </AlertAction>}
  </Alert>;
}
