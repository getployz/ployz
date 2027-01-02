import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import type { BucketPlace } from "@ployz/sdk";
import { ArchiveIcon } from "lucide-react";
import { toast } from "sonner";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { SettingsEmpty, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsAddButton, SettingsFoot, SettingsSection } from "#/components/settings/settings-section";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Sheet, SheetContent, SheetDescription, SheetFooter, SheetHeader, SheetTitle } from "#/components/ui/sheet";
import { Spinner } from "#/components/ui/spinner";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { useMinute } from "#/hooks/use-minute";
import { AddBackupDialog } from "#/modules/backups/add-backup-dialog";
import { AddBucketDialog } from "#/modules/backups/add-bucket-dialog";
import { BackupList } from "#/modules/backups/backup-list";
import { bucketHost, bucketLabel, failureText, lastKeptUntil, volumeStatus } from "#/modules/backups/backup-view";
import { type BackupBucket, type BackupVolume, placeKey } from "#/modules/backups/backups";
import { backupsQuery, useChangeBackups } from "#/modules/backups/backups.queries";
import { useFleet, useLiveCluster } from "#/modules/live-cluster/live-cluster-provider";
import { useMemberGate } from "#/modules/organization/members.queries";
import { refusalFor } from "#/modules/organization/permissions";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { formatRelativeTime } from "#/utils/relative-time";

export function BackupsSettings({ organizationSlug }: { organizationSlug: string }) {
  const overview = useQuery(backupsQuery(organizationSlug));
  const operate = useMemberGate(organizationSlug, "servers:operate", refusalFor("servers:operate")).allowed;
  const read = overview.data;
  if (read === undefined || read.state === "unreachable") {
    const loading = overview.isError ? overview.error.message : "Loading…";
    return <SettingsSection id="backups" title="Backups">
      <SettingsEmpty title={read === undefined ? loading : "Your servers didn't answer."} />
    </SettingsSection>;
  }
  return <div className="flex flex-col gap-8">
    <Buckets organizationSlug={organizationSlug} buckets={read.buckets} operate={operate} />
    {read.buckets.length === 0 ? null
      : <BackedUpVolumes organizationSlug={organizationSlug} volumes={read.volumes} buckets={read.buckets.map(({ place }) => place)} operate={operate} />}
  </div>;
}

function Buckets({ organizationSlug, buckets, operate }: { organizationSlug: string; buckets: readonly BackupBucket[]; operate: boolean }) {
  const [form, setForm] = useState<{ readonly replacing: BucketPlace | null } | null>(null);
  const [removing, setRemoving] = useState<BackupBucket | null>(null);
  const add = () => setForm({ replacing: null });
  return <SettingsSection id="backups" title="Buckets">
    {buckets.length > 0 ? null : <SettingsEmpty title="No bucket yet" actions={operate ? <Button onClick={add}>Add bucket</Button> : undefined}>
      {operate ? "Backups go to an S3-compatible bucket you own." : null}
    </SettingsEmpty>}
    {buckets.map((bucket) => <SettingsListItem key={placeKey(bucket.place)} media={<ArchiveIcon />} label={bucket.place.bucket}
      hint={bucket.region === null ? bucketHost(bucket.place) : `${bucketHost(bucket.place)} · ${bucket.region}`} commit="none"
      actions={operate ? <>
        <Button variant="outline" size="sm" aria-label={`Replace the key for ${bucket.place.bucket}`} onClick={() => setForm({ replacing: bucket.place })}>Replace key</Button>
        <Button variant="outline" size="sm" aria-label={`Remove ${bucket.place.bucket}`} onClick={() => setRemoving(bucket)}>Remove</Button>
      </> : undefined}>
      {bucket.problem === null ? null : <p className="text-sm text-warning">{bucket.problem}</p>}
    </SettingsListItem>)}
    {operate && buckets.length > 0 ? <SettingsFoot><SettingsAddButton onClick={add}>Add bucket</SettingsAddButton></SettingsFoot> : null}
    <AddBucketDialog organizationSlug={organizationSlug} replacing={form?.replacing ?? null} open={form !== null}
      onOpenChange={(open) => { if (!open) setForm(null); }} />
    {removing === null ? null : <RemoveBucket organizationSlug={organizationSlug} bucket={removing} onClose={() => setRemoving(null)} />}
  </SettingsSection>;
}

function RemoveBucket({ organizationSlug, bucket: { place, backsUp, backsUpDeleted }, onClose }: { organizationSlug: string; bucket: BackupBucket; onClose: () => void }) {
  const change = useChangeBackups(organizationSlug);
  const used = backsUp.length > 0;
  async function remove() {
    if (backsUpDeleted.length > 0) await change.mutateAsync({ volumes: { volumes: [...backsUpDeleted] } });
    await change.mutateAsync({ remove_bucket: place });
  }
  return <ConfirmDialog open onOpenChange={(open) => { if (!open) onClose(); }}
    title={used ? `${place.bucket} is in use` : `Remove bucket ${place.bucket}?`}
    description={used ? `It backs up ${backsUp.join(", ")}. Remove ${backsUp.length === 1 ? "that backup" : "those backups"} first.`
      : "You won't be able to restore the backups in it. Its files stay."}
    failure={change.error?.message} actionLabel="Remove" actionDisabled={used} variant="destructive"
    onConfirm={() => remove().then(() => {
      toast("Bucket removed");
      onClose();
    }, () => {})} />;
}

function BackedUpVolumes({ organizationSlug, volumes, buckets, operate }: {
  organizationSlug: string; volumes: readonly BackupVolume[]; buckets: readonly BucketPlace[]; operate: boolean;
}) {
  const now = useMinute() ?? new Date();
  const [open, setOpen] = useState<string | null>(null);
  const none = volumes.every(({ bucket }) => bucket === null);
  return <SettingsSection id="backed-up-volumes" title="Volumes" description={none ? "Backups are added per volume." : undefined}>
    {volumes.length === 0 ? <SettingsEmpty title="No backups yet" /> : <Table aria-label="Volumes">
      <TableHeader>
        <TableRow>
          <TableHead className="pl-4">Volume</TableHead>
          <TableHead className="max-sm:hidden">Environment</TableHead>
          <TableHead className="max-sm:hidden">Bucket</TableHead>
          <TableHead className="max-sm:hidden">Last backup</TableHead>
          <TableHead className="pr-4 text-right">Status</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {volumes.map((row) => {
          const status = volumeStatus(row);
          const latest = row.backups[0];
          return <TableRow key={row.origin}>
            <TableCell className="w-1/3 max-w-0 pl-4 font-medium">
              <button type="button" className="block max-w-full truncate hover:underline" onClick={() => setOpen(row.origin)}>{row.of?.name ?? row.origin}</button>
            </TableCell>
            <TableCell className="text-muted-foreground max-sm:hidden">{row.environment ?? "—"}</TableCell>
            <TableCell className="text-muted-foreground max-sm:hidden">{row.bucket === null ? "None" : bucketLabel(row.bucket, buckets)}</TableCell>
            <TableCell className="max-sm:hidden">{latest === undefined ? "—" : formatRelativeTime(new Date(latest.snappedAt), now)}</TableCell>
            <TableCell className="pr-4 text-right"><Badge variant={status.tone}>{status.label}</Badge></TableCell>
          </TableRow>;
        })}
      </TableBody>
    </Table>}
    {operate ? <AddBackup organizationSlug={organizationSlug} /> : null}
    <VolumeBackupsSheet organizationSlug={organizationSlug} volume={volumes.find(({ origin }) => origin === open) ?? null} operate={operate}
      onClose={() => setOpen(null)} />
  </SettingsSection>;
}

function AddBackup({ organizationSlug }: { organizationSlug: string }) {
  const { state, connect } = useLiveCluster();
  const fleet = useFleet();
  const [adding, setAdding] = useState(false);
  return <SettingsFoot>
    <SettingsAddButton disabled={state.kind === "approving"} onClick={() => {
      setAdding(true);
      if (fleet === null) connect();
    }}>Add backup</SettingsAddButton>
    {adding && state.kind === "failed" ? <ProblemAlert problem={state.problem} organizationSlug={organizationSlug} from="server" /> : null}
    {adding && fleet !== null ? <AddBackupDialog organizationSlug={organizationSlug} fleet={fleet} onClose={() => setAdding(false)} /> : null}
  </SettingsFoot>;
}

function VolumeBackupsSheet({ organizationSlug, volume, operate, onClose }: {
  organizationSlug: string; volume: BackupVolume | null; operate: boolean; onClose: () => void;
}) {
  const now = useMinute() ?? new Date();
  const change = useChangeBackups(organizationSlug);
  const last = lastKeptUntil(volume?.backups ?? []);
  function close() {
    change.reset();
    onClose();
  }
  function footer() {
    if (!operate || volume === null || volume.of === null || volume.bucket === null) return null;
    const volumes = [volume.of];
    return <SheetFooter>
      {change.isError ? <p role="alert" className="text-sm text-destructive">{change.error.message}</p> : null}
      <Button variant="outline" disabled={change.isPending} onClick={() => change.mutate({ volumes: { volumes } }, {
        onSuccess: () => {
          toast("Backup removed");
          close();
        },
      })}>{change.isPending ? <Spinner data-icon="inline-start" /> : null}Remove backup</Button>
    </SheetFooter>;
  }
  return <Sheet open={volume !== null} onOpenChange={(next) => { if (!next) close(); }}>
    <SheetContent className="gap-0 data-[side=right]:sm:max-w-3xl">
      <SheetHeader>
        <SheetTitle>{volume?.of?.name ?? volume?.origin}</SheetTitle>
        <SheetDescription>{last === null ? null : `Last backup kept until ${last}`}</SheetDescription>
      </SheetHeader>
      <div className="flex min-h-0 flex-1 flex-col gap-6 overflow-y-auto px-4 pb-4">
        {volume === null || volume.unread === null ? null : <p role="alert" className="text-sm text-destructive">{`Couldn't read its backups: ${volume.unread}`}</p>}
        {volume === null || volume.unread !== null || volume.failure === null ? null : <p role="alert" className="text-sm text-destructive">{failureText(volume.failure, now)}</p>}
        {volume === null ? null : <BackupList backups={volume.backups} />}
      </div>
      {footer()}
    </SheetContent>
  </Sheet>;
}
