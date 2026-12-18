import { useState } from "react";
import { CameraIcon, MoreHorizontalIcon } from "lucide-react";
import { DropdownMenu, DropdownMenuContent, DropdownMenuGroup, DropdownMenuItem, DropdownMenuLabel, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { Button } from "#/components/ui/button";
import { FieldError } from "#/components/ui/field";
import { Spinner } from "#/components/ui/spinner";
import { SettingsEmpty } from "#/components/settings/settings-list";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { useMinute } from "#/hooks/use-minute";
import type { ListedSnapshot, SnapshotKind } from "@ployz/sdk";
import { ConfirmDialog } from "#/components/confirm-dialog";
import type { RoleGate } from "#/modules/organization/members.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { volumeProblem } from "#/modules/volumes/approval";
import { size } from "#/modules/volumes/places";
import type { VolumeSnapshots as SnapshotsRead } from "#/modules/volumes/volumes";
import { lossMoment } from "#/utils/relative-time";

const KIND = {
  hourly: "Hourly",
  before_deploy: "Before deploy",
  asked: "Asked for by a service",
  manual: "Manual",
} satisfies Record<SnapshotKind, string>;

export function VolumeSnapshots({ organizationSlug, volumeName, service, sharedWrites, snapshots, take, restore, restoreGate }: {
  organizationSlug: string;
  volumeName: string;
  service: string | null;
  sharedWrites: boolean;
  snapshots: SnapshotsRead | undefined | null;
  take: { run: () => Promise<void>; pending: boolean } | null;
  restore: (snapshot: ListedSnapshot, keepAsNew: boolean) => Promise<void>;
  restoreGate: RoleGate;
}) {
  const now = useMinute() ?? new Date();
  const [error, setError] = useState<string | null>(null);
  const deploySnapshots = service !== null && !sharedWrites;
  const closed = sharedWrites ? "Not available for shared writes" : restoreGate.allowed ? null : restoreGate.reason;
  const [restoring, setRestoring] = useState<{ snapshot: ListedSnapshot; keepAsNew: boolean } | null>(null);
  return <div className="flex flex-col gap-6">
    {error ? <FieldError>{error}</FieldError> : null}
    <SettingsSection id="schedule" title="Schedule">
      <SettingsRow label="Hourly" hint="Kept 24 hours" commit="none" />
      {deploySnapshots ? <SettingsRow label="Before each deploy" hint={`Taken after ${service} stops · kept last 10`} commit="none" /> : null}
    </SettingsSection>
    <SettingsSection id="snapshots" title="Snapshots"
      action={take ? <Button variant="outline" disabled={take.pending}
        onClick={() => { setError(null); take.run().catch((failed: Error) => setError(failed.message)); }}>
        {take.pending ? <Spinner data-icon="inline-start" /> : <CameraIcon data-icon="inline-start" />}Take snapshot
      </Button> : null}>
      {snapshots === null ? <SettingsEmpty title="No server writes it." />
        : snapshots === undefined ? <SettingsEmpty title="Waiting for your servers." />
        : snapshots.kind === "unread" ? <SettingsEmpty title={snapshots.message} />
        : snapshots.snapshots.length === 0 ? <SettingsEmpty title="No snapshots yet." />
        : snapshots.snapshots.map((snapshot) => <SettingsRow key={snapshot.guid} commit="none"
          label={lossMoment(new Date(snapshot.created_unix_seconds * 1000), now)} hint={KIND[snapshot.kind]}
          control={<span className="flex items-center gap-2 text-sm text-muted-foreground">
            {size(snapshot.used_bytes)}
            <DropdownMenu>
              <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`Snapshot ${snapshot.snapshot} actions`} />}>
                <MoreHorizontalIcon />
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="min-w-56">
                {closed === null ? null : <DropdownMenuGroup>
                  <DropdownMenuLabel>{closed}</DropdownMenuLabel>
                </DropdownMenuGroup>}
                <DropdownMenuItem disabled={closed !== null} onClick={() => setRestoring({ snapshot, keepAsNew: false })}>Roll back</DropdownMenuItem>
                <DropdownMenuItem disabled={closed !== null} onClick={() => setRestoring({ snapshot, keepAsNew: true })}>Restore into a new volume</DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </span>} />)}
    </SettingsSection>
    {restoring ? <RestoreConfirm organizationSlug={organizationSlug} volumeName={volumeName} service={service} at={lossMoment(new Date(restoring.snapshot.created_unix_seconds * 1000), now)}
      keepAsNew={restoring.keepAsNew} onClose={() => setRestoring(null)}
      onConfirm={() => restore(restoring.snapshot, restoring.keepAsNew)} /> : null}
  </div>;
}

function RestoreConfirm({ organizationSlug, volumeName, service, at, keepAsNew, onClose, onConfirm }: {
  organizationSlug: string;
  volumeName: string;
  service: string | null;
  at: string;
  keepAsNew: boolean;
  onClose: () => void;
  onConfirm: () => Promise<void>;
}) {
  const [problem, setProblem] = useState<Problem | null>(null);
  return <ConfirmDialog open onOpenChange={(open) => { if (!open) onClose(); }}
    title={keepAsNew ? `Restore ${at} into a new volume?` : `Roll back ${volumeName} to ${at}?`}
    actionLabel={keepAsNew ? "Restore" : "Roll back"}
    description={keepAsNew
      ? "A new volume gets this snapshot's data. Nothing mounts it."
      : `${service ?? "Its service"} gets a new volume with this snapshot's data on the next deploy. ${volumeName} stays, not in use.`}
    failure={problem === null ? null : <ProblemAlert problem={problem} organizationSlug={organizationSlug} from="volume" />}
    onConfirm={async () => {
      setProblem(null);
      try {
        await onConfirm();
        onClose();
      } catch (failed) {
        setProblem(volumeProblem(failed, "Your servers didn't answer."));
      }
    }} />;
}
