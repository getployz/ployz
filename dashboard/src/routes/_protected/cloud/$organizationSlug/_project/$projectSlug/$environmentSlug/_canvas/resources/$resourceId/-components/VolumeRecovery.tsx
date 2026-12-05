import { useState } from "react";
import { DeletionDialog } from "#/components/deletion-dialog";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import type { Places } from "@ployz/sdk";
import { notYet } from "#/modules/volumes/engine";
import { lossTime } from "#/utils/relative-time";

/**
 * The Server that writes a Volume isn't answering, so its Service is stopped until that Server comes back. Two ways out
 * cost writes, and the person types the Environment to accept them: a Mirror takes over at its last copy, or, when a move
 * had already handed the Service to the silent Server, it starts again on the Server the move left, losing what the
 * silent one wrote since the hand-over.
 */
export function VolumeRecovery({ places, volumeName, service, place }: {
  places: Places;
  volumeName: string;
  service: string | null;
  /** `project/environment`, typed to accept the loss. */
  place: string;
}) {
  const [open, setOpen] = useState(false);
  const handedTo = places.handed_to !== null && !places.handed_to.answering ? places.handed_to.server : null;
  const down = handedTo ?? (places.server === null ? places.silent[0]?.server ?? null : null);
  if (down === null || service === null) return null;
  // A hand-over to a silent Server leaves the old copy on the Server it came from.
  const left = handedTo === null ? null : places.not_in_use[0]?.server ?? null;
  const mirror = places.mirrors.find((candidate) => candidate.tone === "good") ?? null;
  const way = left !== null
    ? { label: `Start on ${left}…`, title: `Start on ${left} anyway`, confirm: "Start",
      sentence: `${service} may already be running on ${down}, and writes to ${volumeName} since the move handed it over may be lost.` }
    : mirror !== null
      ? { label: `Restore from ${mirror.server}`, title: "Deploy with data loss", confirm: "Deploy",
        sentence: `${service} may still be running on ${down}, and writes to ${volumeName} ${mirror.newest_unix_seconds === null
          ? `since ${mirror.server}'s last copy`
          : `after ${lossTime(new Date(mirror.newest_unix_seconds * 1000))}`} may be lost.` }
      : null;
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
