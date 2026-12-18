import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { ArchiveIcon } from "lucide-react";
import { SettingsEmpty, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "#/components/ui/sheet";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { useMinute } from "#/hooks/use-minute";
import { ENVIRONMENT_RESOURCE_ROUTE_TO } from "#/lib/environment-routes";
import { AddBucketDialog } from "#/modules/backups/add-bucket-dialog";
import { BackupList, useRestoreServers } from "#/modules/backups/backup-list";
import { bucketName, keptUntil, volumeStatus } from "#/modules/backups/backup-view";
import type { BackedUpVolume, BackupBucket } from "#/modules/backups/backups";
import { backupsQuery } from "#/modules/backups/backups.queries";
import { useMemberGate } from "#/modules/organization/members.queries";
import { refusalFor } from "#/modules/organization/permissions";
import { formatRelativeTime } from "#/utils/relative-time";

export function BackupsSettings({ organizationSlug }: { organizationSlug: string }) {
  const overview = useQuery(backupsQuery(organizationSlug));
  const operate = useMemberGate(organizationSlug, "servers:operate", refusalFor("servers:operate"));
  const [adding, setAdding] = useState(false);
  const read = overview.data;
  if (read === undefined) {
    return <SettingsSection id="backups" title="Backups">
      <SettingsEmpty title={overview.isError ? overview.error.message : "Loading…"} />
    </SettingsSection>;
  }
  const dialog = <AddBucketDialog organizationSlug={organizationSlug} replacing={read.state === "ready"} open={adding} onOpenChange={setAdding} />;
  if (read.state === "unreachable") {
    return <SettingsSection id="backups" title="Backups">
      <SettingsEmpty title="Your servers didn't answer." />
    </SettingsSection>;
  }
  if (read.state === "no_bucket") {
    return <SettingsSection id="backups" title="Backups">
      <SettingsEmpty title="No bucket yet"
        actions={operate.allowed ? <Button onClick={() => setAdding(true)}>Add bucket</Button> : undefined}>
        {operate.allowed ? "Backups go to an S3-compatible bucket you own." : null}
      </SettingsEmpty>
      {dialog}
    </SettingsSection>;
  }
  return <div className="flex flex-col gap-8">
    <SettingsSection id="backups" title="Backups">
      <Bucket bucket={read.bucket} replace={operate.allowed ? () => setAdding(true) : null} />
      {dialog}
    </SettingsSection>
    <BackedUpVolumes organizationSlug={organizationSlug} volumes={read.volumes.filter((row) => row.volume !== null || row.backups.length > 0)} record={read.bucket.record} canRestore={operate.allowed} />
  </div>;
}

function Bucket({ bucket, replace }: { bucket: BackupBucket; replace: (() => void) | null }) {
  const { name, host } = bucketName(bucket);
  return <SettingsListItem media={<ArchiveIcon />} label={name} hint={`${host} · ${bucket.region}`} commit="none"
    actions={replace === null ? undefined : <Button variant="outline" size="sm" onClick={replace}>Replace</Button>} />;
}

function BackedUpVolumes({ organizationSlug, volumes, record, canRestore }: { organizationSlug: string; volumes: readonly BackedUpVolume[]; record: string; canRestore: boolean }) {
  const now = useMinute() ?? new Date();
  const [open, setOpen] = useState<BackedUpVolume | null>(null);
  return <SettingsSection id="backed-up-volumes" title="Volumes">
    {volumes.length === 0 ? <SettingsEmpty title="No volumes yet" /> : <Table aria-label="Volumes">
      <TableHeader>
        <TableRow>
          <TableHead className="pl-4">Volume</TableHead>
          <TableHead className="max-sm:hidden">Environment</TableHead>
          <TableHead>Last backup</TableHead>
          <TableHead className="pr-4 text-right">Status</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {volumes.map((row) => {
          const status = volumeStatus(row);
          const latest = row.backups[0];
          return <TableRow key={row.origin}>
            <TableCell className="max-w-0 truncate pl-4 font-medium">
              {row.volume === null
                ? <button type="button" className="truncate hover:underline" onClick={() => setOpen(row)}>{row.name ?? row.origin}</button>
                : <Link className="truncate hover:underline" to={ENVIRONMENT_RESOURCE_ROUTE_TO} search={{ tab: "backups" }}
                    params={{ organizationSlug, projectSlug: row.volume.environment.project, environmentSlug: row.volume.environment.environment, resourceId: row.volume.id }}>
                    {row.volume.name}
                  </Link>}
            </TableCell>
            <TableCell className="text-muted-foreground max-sm:hidden">{row.environment === null ? "—" : `${row.environment.project} / ${row.environment.environment}`}</TableCell>
            <TableCell>{latest === undefined ? "—" : formatRelativeTime(new Date(latest.snappedAt), now)}</TableCell>
            <TableCell className="pr-4 text-right"><Badge variant={status.tone}>{status.label}</Badge></TableCell>
          </TableRow>;
        })}
      </TableBody>
    </Table>}
    <DeletedVolumeSheet organizationSlug={organizationSlug} volume={open} record={record} canRestore={canRestore} onClose={() => setOpen(null)} />
  </SettingsSection>;
}

function DeletedVolumeSheet({ organizationSlug, volume, record, canRestore, onClose }: {
  organizationSlug: string;
  volume: BackedUpVolume | null;
  record: string;
  canRestore: boolean;
  onClose: () => void;
}) {
  const servers = useRestoreServers(organizationSlug);
  const last = volume === null || volume.backups.length === 0 ? null : Math.max(...volume.backups.map((backup) => backup.keptUntil));
  return <Sheet open={volume !== null} onOpenChange={(next) => { if (!next) onClose(); }}>
    <SheetContent className="gap-0 data-[side=right]:sm:max-w-3xl">
      <SheetHeader>
        <SheetTitle>{volume?.name}</SheetTitle>
        <SheetDescription>{volume === null || last === null ? null : `Deleted · ${keptUntil(last)}`}</SheetDescription>
      </SheetHeader>
      <div className="flex min-h-0 flex-1 flex-col gap-6 overflow-y-auto px-4 pb-4">
        {volume === null ? null : <BackupList backups={volume.backups} restore={canRestore ? {
          organizationSlug, environment: volume.environment, origin: volume.origin, record, volumeName: volume.name ?? volume.origin, replaces: false, servers, taken: new Set(),
        } : null} />}
      </div>
    </SheetContent>
  </Sheet>;
}
