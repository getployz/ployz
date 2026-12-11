import { useState } from "react";
import type { EnvironmentRef, RestoreListing, VolumeListing } from "@ployz/sdk";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import type { RoleGate } from "#/modules/organization/members.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { useTrashRestoreRetry } from "./trash.queries";

const DEFAULT_TRASH_BOUND_BYTES = 5_000_000_000;

export function TrashRestorePending({
  organizationSlug,
  environment,
  volume,
  restore,
  namespace,
  gate,
}: {
  organizationSlug: string;
  environment: EnvironmentRef;
  volume: VolumeListing;
  restore: RestoreListing;
  namespace: string | null;
  gate: RoleGate;
}) {
  const bound = volume.storage.kind === "provisioned" ? volume.storage.maximumBytes : DEFAULT_TRASH_BOUND_BYTES;
  const retry = useTrashRestoreRetry(organizationSlug, environment)(restore, namespace, bound);
  const [running, setRunning] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);

  if (running) {
    return (
      <Alert>
        <Spinner aria-hidden />
        <AlertTitle>Restoring from server trash</AlertTitle>
        <AlertDescription>A deploy waits until it lands.</AlertDescription>
      </Alert>
    );
  }

  return (
    <Alert>
      <AlertTitle>Not restored yet</AlertTitle>
      <AlertDescription>
        From server trash. A deploy waits until it lands.
        {problem === null ? null : <ProblemAlert problem={problem} organizationSlug={organizationSlug} from="trash" />}
      </AlertDescription>
      {retry === null || !gate.allowed ? null : (
        <AlertAction>
          <Button
            variant="outline"
            size="sm"
            title={gate.reason}
            onClick={() => {
              setRunning(true);
              setProblem(null);
              retry()
                .catch((failed: Error) => {
                  const next = problemOf(failed, (error) => toErrorMessage(error, "Your servers didn't answer."));
                  if (next.cancelled !== true) setProblem(next);
                })
                .finally(() => setRunning(false));
            }}
          >
            Try again
          </Button>
        </AlertAction>
      )}
    </Alert>
  );
}
