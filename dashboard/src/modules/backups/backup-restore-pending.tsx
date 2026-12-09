import { useState } from "react";
import type { EnvironmentRef, MachineId, RestoreListing } from "@ployz/sdk";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuGroup, DropdownMenuItem, DropdownMenuLabel, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { Spinner } from "#/components/ui/spinner";
import type { RoleGate } from "#/modules/organization/members.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { volumeProblem } from "#/modules/volumes/approval";
import { useRestoreProgress } from "#/modules/volumes/volumes.queries";
import { useRestoreServers } from "./backup-list";
import { useBackupRestoreRetry } from "./backups.queries";

/** A restore from a backup that hasn't landed: its copy running, or a way to run it again on a Server. */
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
  const servers = useRestoreServers(organizationSlug).filter((server) => !server.offline);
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
  const start = (server: MachineId) => {
    if (retry === null) return;
    setProblem(null);
    retry(server).catch((refused: Error) => setProblem(volumeProblem(refused, "Your servers didn't answer.")));
  };
  const again = failed?.run.terms.machine ?? (servers.length === 1 ? servers[0]?.id ?? null : null);
  return <Alert>
    <AlertTitle>Not restored yet</AlertTitle>
    <AlertDescription>
      From {from}. A deploy waits until it lands.
      {shown === null ? null : <ProblemAlert problem={shown} organizationSlug={organizationSlug} from="volume" />}
    </AlertDescription>
    {retry === null || !gate.allowed ? null : <AlertAction>
      {again !== null
        ? <Button variant="outline" size="sm" onClick={() => start(again)}>{label}</Button>
        : <DropdownMenu>
          <DropdownMenuTrigger render={<Button variant="outline" size="sm" disabled={servers.length === 0} />}>{label} on…</DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuGroup>
              <DropdownMenuLabel>Restore on</DropdownMenuLabel>
              {servers.map((server) => <DropdownMenuItem key={server.id} onClick={() => start(server.id)}>{server.name}</DropdownMenuItem>)}
            </DropdownMenuGroup>
          </DropdownMenuContent>
        </DropdownMenu>}
    </AlertAction>}
  </Alert>;
}
