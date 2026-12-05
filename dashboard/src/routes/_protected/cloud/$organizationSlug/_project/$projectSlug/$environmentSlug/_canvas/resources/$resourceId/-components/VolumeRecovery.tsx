import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { DeletionDialog } from "#/components/deletion-dialog";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import type { EnvironmentRef, Places } from "@ployz/sdk";
import { notYet } from "#/modules/volumes/engine";
import { failoverChoicesQuery } from "#/modules/volumes/volumes.queries";
import { lossTime } from "#/utils/relative-time";

/**
 * The Server that writes a Volume isn't answering, so its Service is stopped until that Server comes back. Two ways out
 * cost writes, and the person types the Environment to accept them: a Mirror takes over at its last copy, or, when a move
 * had already handed the Service to the silent Server, it starts again on the Server the move left, losing what the
 * silent one wrote since the hand-over.
 */
export function VolumeRecovery({ organizationSlug, environment, volumeId, places, volumeName, service, place }: {
  organizationSlug: string;
  environment: EnvironmentRef;
  volumeId: string;
  places: Places;
  volumeName: string;
  service: string | null;
  /** `project/environment`, typed to accept the loss. */
  place: string;
}) {
  const [open, setOpen] = useState(false);
  const handedTo = places.handed_to !== null && !places.handed_to.answering ? places.handed_to.server : null;
  const down = handedTo ?? (places.server === null ? places.silent[0]?.server ?? null : null);
  const { data: read } = useQuery({ ...failoverChoicesQuery(organizationSlug, environment, volumeId), enabled: down !== null && service !== null });
  if (down === null || service === null) return null;
  // A hand-over to a silent Server leaves the old copy on the Server it came from, which starts again from its Mirror.
  const left = handedTo === null ? null : places.not_in_use[0]?.server ?? null;
  const choices = read?.kind === "read" ? read.choices : [];
  const choice = left !== null ? choices.find((candidate) => candidate.server_name === left) : choices[0];
  const lost = choice === undefined ? "" : `writes to ${volumeName} after ${lossTime(new Date(choice.taken_at))} may be lost.`;
  const way = choice === undefined ? null : left !== null
    ? { label: `Start on ${left}…`, title: `Start on ${left} anyway`, confirm: "Start",
      sentence: `${service} may already be running on ${down}, and ${lost}` }
    : { label: `Restore from ${choice.server_name}`, title: "Deploy with data loss", confirm: "Deploy",
      sentence: `${service} may still be running on ${down}, and ${lost}` };
  return <>
    <Alert variant="destructive">
      <AlertTitle>{left !== null ? `${service} is stopped: handed to ${down}, which isn't answering` : `${down} isn't answering · ${service} is stopped`}</AlertTitle>
      <AlertDescription>{left !== null ? `If ${down} comes back, Deploy again to finish the move.` : `If ${down} comes back first, ${service} starts again with nothing lost.`}</AlertDescription>
      {way ? <AlertAction><Button variant="outline" size="sm" onClick={() => setOpen(true)}>{way.label}</Button></AlertAction> : null}
    </Alert>
    {way ? <DeletionDialog open={open} onOpenChange={setOpen} title={way.title} place={place} confirmLabel={way.confirm} items={[]}
      sentence={() => way.sentence}
      callbacks={{ load: () => Promise.resolve({ items: [], evidence: null }), confirm: notYet }} /> : null}
  </>;
}
