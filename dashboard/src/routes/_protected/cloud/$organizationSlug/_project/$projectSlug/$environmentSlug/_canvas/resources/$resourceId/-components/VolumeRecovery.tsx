import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { DeletionDialog } from "#/components/deletion-dialog";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import type { EnvironmentRef, FailoverChoice, MachineId, Places, RestoreStaged } from "@ployz/sdk";
import { lossSeconds } from "#/modules/volumes/confirmation";
import { failoverChoicesQuery, startAnywayTermsQuery, useConfirmStart, type StartProgress } from "#/modules/volumes/volumes.queries";
import { lossTime } from "#/utils/relative-time";
import type { VolumeServer } from "./VolumeMirrors";

export function VolumeRecovery({ organizationSlug, environment, volumeId, places, volumeName, service, place, servers, stage }: {
  organizationSlug: string;
  environment: EnvironmentRef;
  volumeId: string;
  places: Places;
  volumeName: string;
  service: string | null;
  place: string;
  servers: readonly VolumeServer[];
  stage: (choice: FailoverChoice) => Promise<RestoreStaged>;
}) {
  const [opened, setOpened] = useState<Way | null>(null);
  const confirm = useConfirmStart(organizationSlug, environment, volumeId);
  const handedTo = places.handed_to !== null && !places.handed_to.answering ? places.handed_to.server : null;
  const down = handedTo ?? (places.server === null ? places.silent[0]?.server ?? null : null);
  const left = handedTo === null ? null : places.not_in_use[0]?.server ?? null;
  const leftId = servers.find((server) => server.name === left)?.id ?? null;
  const live = down !== null && service !== null;
  const { data: read } = useQuery({ ...failoverChoicesQuery(organizationSlug, environment, volumeId), enabled: live && handedTo === null });
  const terms = useQuery({ ...startAnywayTermsQuery(organizationSlug, environment, volumeId, leftId), enabled: live });
  const failoverRun = (choice: FailoverChoice, shownService: string) => {
    const progress: StartProgress = { approval: null, taken: false };
    let staged: RestoreStaged | null = null;
    return async () => {
      staged ??= await stage(choice);
      await confirm.failover.mutateAsync({ progress, choice, service: shownService, staged });
    };
  };
  const startAnywayRun = (server: MachineId) => {
    const progress: StartProgress = { approval: null, taken: false };
    return async () => {
      if (!terms.data) throw terms.error ?? new Error("Waiting for your servers.");
      await confirm.startAnyway.mutateAsync({ progress, server, lossSeconds: lossSeconds(terms.data) });
    };
  };
  const choice = handedTo === null && read?.kind === "read" ? read.choices[0] : undefined;
  const since = (seconds: number) => `writes to ${volumeName} after ${lossTime(new Date(seconds * 1000))} may be lost.`;
  const way: Way | null = !live ? null : leftId !== null && left !== null
    ? { label: `Start on ${left}…`, title: `Start on ${left} anyway`, confirm: "Start",
      sentence: `${service} may already be running on ${down}, and ${terms.data
        ? since(lossSeconds(terms.data))
        : `writes to ${volumeName} since the move handed it over may be lost.`}`,
      run: startAnywayRun(leftId) }
    : choice !== undefined
      ? { label: `Restore from ${choice.server_name}`, title: "Deploy with data loss", confirm: "Deploy",
        sentence: `${service} may still be running on ${down}, and ${since(Math.floor(choice.taken_at / 1000))}`,
        run: failoverRun(choice, service) }
      : null;
  return <>
    {live ? <Alert variant="destructive">
      <AlertTitle>{left !== null ? `${service} is stopped: handed to ${down}, which isn't answering` : `${down} isn't answering · ${service} is stopped`}</AlertTitle>
      <AlertDescription>{left !== null ? `If ${down} comes back, Deploy again to finish the move.` : `If ${down} comes back first, ${service} starts again with nothing lost.`}</AlertDescription>
      {way ? <AlertAction><Button variant="outline" size="sm" onClick={() => setOpened(way)}>{way.label}</Button></AlertAction> : null}
    </Alert> : null}
    {opened === null ? null : <WayDialog way={opened} place={place} onClose={() => setOpened(null)} />}
  </>;
}

type Way = { label: string; title: string; confirm: string; sentence: string; run: () => Promise<void> };

function WayDialog({ way, place, onClose }: { way: Way; place: string; onClose: () => void }) {
  return <DeletionDialog open onOpenChange={(open) => { if (!open) onClose(); }} title={way.title} place={place} confirmLabel={way.confirm} items={[]}
    sentence={() => way.sentence}
    callbacks={{ load: () => Promise.resolve({ items: [], evidence: null }), confirm: way.run }} />;
}
