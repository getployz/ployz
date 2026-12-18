import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { EnvironmentRef, VolumeListing } from "@ployz/sdk";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import type { RoleGate } from "#/modules/organization/members.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { volumeProblem } from "#/modules/volumes/approval";
import { restoreSource } from "#/modules/volumes/places";
import { BackupRestorePending } from "#/modules/backups/backup-restore-pending";
import { TrashRestorePending } from "#/modules/trash/trash-restore-pending";
import { approvedRestore } from "#/modules/volumes/restore";
import { placesQuery, snapshotsQuery, useRestoreProgress, useRestoreRun } from "#/modules/volumes/volumes.queries";

export function VolumeRestore({ organizationSlug, environment, volume, volumes, gate }: {
  organizationSlug: string;
  environment: EnvironmentRef;
  volume: VolumeListing;
  volumes: readonly VolumeListing[];
  gate: RoleGate;
}) {
  const queryClient = useQueryClient();
  const owner = useSessionOwner(organizationSlug);
  const progress = useRestoreProgress(organizationSlug, volume.id);
  const run = useRestoreRun(organizationSlug, environment);
  const [problem, setProblem] = useState<Problem | null>(null);
  const restore = volume.restore;
  const source = volumes.find((other) => other.name === restore?.from) ?? null;
  const { data: read } = useQuery(placesQuery(organizationSlug, environment));
  const places = read?.kind === "read" && source !== null ? read.places[source.id] ?? null : null;
  const namespace = read?.kind === "read" ? read.namespace : null;
  const machine = places?.machine ?? null;
  const { data: snapshots } = useQuery({
    ...snapshotsQuery(organizationSlug, environment, source?.id ?? "", machine ?? ""),
    enabled: restore?.state === "pending" && source !== null && machine !== null && !progress.running,
  });
  if (restore === undefined || restore.state !== "pending" || restore.moved) return null;
  const from = restoreSource(restore);
  if (restore.backup !== undefined) {
    return <BackupRestorePending organizationSlug={organizationSlug} environment={environment} volumeId={volume.id} restore={restore} from={from}
      namespace={namespace} gate={gate} />;
  }
  if (restore.trash !== undefined) {
    return <TrashRestorePending organizationSlug={organizationSlug} environment={environment} volume={volume} restore={restore}
      namespace={namespace} gate={gate} />;
  }
  if (progress.running) {
    return <Alert>
      <Spinner aria-hidden />
      <AlertTitle>Restoring from {from}</AlertTitle>
      <AlertDescription>A deploy waits until it lands.</AlertDescription>
    </Alert>;
  }
  const taken = snapshots?.kind === "read" ? snapshots.snapshots.filter((snapshot) => snapshot.created_unix_seconds === restore.at) : [];
  const point = taken.length === 1 ? taken[0] ?? null : null;
  const names = restore.source !== undefined && restore.into !== undefined && restore.birth !== undefined
    ? { source: restore.source, into: restore.into, birth: restore.birth } : null;
  const ready = names !== null && namespace !== null && machine !== null && point !== null;
  const { failed } = progress;
  const shown = problem ?? (failed === null ? null : volumeProblem(failed.error, "Your servers didn't answer."));
  return <Alert>
    <AlertTitle>Not restored yet</AlertTitle>
    <AlertDescription>
      From {from}. A deploy waits until it lands.
      {shown === null ? null : <ProblemAlert problem={shown} organizationSlug={organizationSlug} from="volume" />}
    </AlertDescription>
    {ready ? <AlertAction><Button variant="outline" size="sm" disabled={!gate.allowed} title={gate.reason} onClick={() => {
      setProblem(null);
      const terms = {
        namespace, machine, source: names.source, into: names.into, birth: names.birth,
        point: { guid: point.guid, takenAtSeconds: point.created_unix_seconds }, sourceBirth: restore.source_birth ?? null,
      };
      const kept = failed !== null && JSON.stringify(failed.run.terms) === JSON.stringify(terms) && Date.now() < failed.run.expiresAt
        ? { approval: failed.run.step, expiresAt: failed.run.expiresAt } : null;
      (kept === null ? approvedRestore(queryClient, organizationSlug, owner, terms) : Promise.resolve(kept))
        .then(({ approval, expiresAt }) => run.mutate({ volumeId: volume.id, terms, step: approval, expiresAt }))
        .catch((refused: Error) => setProblem(volumeProblem(refused, "Your servers didn't answer.")));
    }}>{failed === null ? "Restore" : "Try again"}</Button></AlertAction> : null}
  </Alert>;
}
