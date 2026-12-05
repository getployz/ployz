import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { EnvironmentRef, VolumeListing } from "@ployz/sdk";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { FieldError } from "#/components/ui/field";
import { Spinner } from "#/components/ui/spinner";
import { restoreSource } from "#/modules/volumes/places";
import { approvedRestore } from "#/modules/volumes/restore";
import { placesQuery, snapshotsQuery, useRestoreProgress, useRestoreRun } from "#/modules/volumes/volumes.queries";

/**
 * A restored Volume whose data hasn't landed: Restoring while this browser's copy runs, otherwise not restored yet, with
 * the restore to run again when this page can name everything its approval needs.
 */
export function VolumeRestore({ organizationSlug, environment, volume, volumes }: {
  organizationSlug: string;
  environment: EnvironmentRef;
  volume: VolumeListing;
  volumes: readonly VolumeListing[];
}) {
  const queryClient = useQueryClient();
  const progress = useRestoreProgress(organizationSlug, volume.id);
  const run = useRestoreRun(organizationSlug, environment);
  const [error, setError] = useState<string | null>(null);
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
  if (progress.running) {
    return <Alert>
      <Spinner aria-hidden />
      <AlertTitle>Restoring from {from}</AlertTitle>
      <AlertDescription>A deploy waits until it lands.</AlertDescription>
    </Alert>;
  }
  const point = snapshots?.kind === "read" ? snapshots.snapshots.find((snapshot) => snapshot.created_unix_seconds === restore.at) ?? null : null;
  const names = restore.source !== undefined && restore.into !== undefined && restore.birth !== undefined
    ? { source: restore.source, into: restore.into, birth: restore.birth } : null;
  const ready = names !== null && namespace !== null && machine !== null && point !== null;
  const shown = error ?? progress.error;
  return <Alert>
    <AlertTitle>Not restored yet</AlertTitle>
    <AlertDescription>
      From {from}. A deploy waits until it lands.
      {shown ? <FieldError>{shown}</FieldError> : null}
    </AlertDescription>
    {ready ? <AlertAction><Button variant="outline" size="sm" onClick={() => {
      setError(null);
      const terms = {
        namespace, machine, source: names.source, into: names.into, birth: names.birth,
        point: { guid: point.guid, takenAtSeconds: point.created_unix_seconds }, sourceBirth: restore.source_birth ?? null,
      };
      approvedRestore(queryClient, organizationSlug, terms)
        .then((step) => run.mutate({ volumeId: volume.id, terms, step }))
        .catch((failed: Error) => setError(failed.message));
    }}>Restore</Button></AlertAction> : null}
  </Alert>;
}
