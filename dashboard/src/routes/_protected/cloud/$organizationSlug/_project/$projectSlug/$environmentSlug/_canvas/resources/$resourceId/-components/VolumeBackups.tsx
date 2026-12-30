import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { toast } from "sonner";
import type { EnvironmentRef } from "@ployz/sdk";
import { SettingsEmpty } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { FieldError } from "#/components/ui/field";
import { Spinner } from "#/components/ui/spinner";
import { useMinute } from "#/hooks/use-minute";
import { BackupList, type RestoreServer } from "#/modules/backups/backup-list";
import { BACKUP_NOW_TOAST, bucketName, failureText, lastBackupText } from "#/modules/backups/backup-view";
import { backUpNowServerFn } from "#/modules/backups/backups.functions";
import { backupsKey, volumeBackupsQuery } from "#/modules/backups/backups.queries";
import { useMemberGate, type RoleGate } from "#/modules/organization/members.queries";
import { refusalFor } from "#/modules/organization/permissions";

export function VolumeBackups({ organizationSlug, environment, volumeId, volumeName, replaces, servers, taken, restoreGate }: {
  organizationSlug: string;
  environment: EnvironmentRef;
  volumeId: string;
  volumeName: string;
  replaces: boolean;
  servers: readonly RestoreServer[];
  taken: ReadonlySet<string>;
  restoreGate: RoleGate;
}) {
  const now = useMinute() ?? new Date();
  const queryClient = useQueryClient();
  const read = useQuery(volumeBackupsQuery(organizationSlug, environment, volumeId));
  const deployGate = useMemberGate(organizationSlug, "changes:deploy", refusalFor("changes:deploy"));
  const backUp = useMutation({
    mutationFn: () => backUpNowServerFn({ data: { organizationSlug, environment, volumeId } }),
    onSuccess: (done) => {
      toast(BACKUP_NOW_TOAST[done.state]);
      void queryClient.invalidateQueries({ queryKey: backupsKey(organizationSlug) });
    },
  });
  const backups = read.data;

  if (backups === undefined) {
    return <SettingsSection id="backups" title="Backups">
      <SettingsEmpty title={read.isError ? read.error.message : "Loading…"} />
    </SettingsSection>;
  }
  if (backups.state === "unreachable") {
    return <SettingsSection id="backups" title="Backups"><SettingsEmpty title="Your servers didn't answer." /></SettingsSection>;
  }
  if (backups.state === "no_bucket") {
    return <SettingsSection id="backups" title="Backups">
      <SettingsEmpty title="No bucket yet" actions={<Button variant="outline" render={<Link to="/cloud/$organizationSlug/~/settings"
        params={{ organizationSlug }} search={{ section: "backups" }} />}>Open Backups settings</Button>} />
    </SettingsSection>;
  }

  return <div className="flex flex-col gap-6">
    <div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
      <div className="flex min-w-48 flex-1 flex-col gap-1">
        <h2 className="text-base font-semibold">{lastBackupText(backups.backups, now) ?? "Not protected yet"}</h2>
        <p className="text-sm text-muted-foreground">To {bucketName(backups.bucket).name}</p>
      </div>
      {deployGate.allowed ? <Button disabled={backUp.isPending} onClick={() => backUp.mutate()}>
        {backUp.isPending ? <Spinner data-icon="inline-start" /> : null}Back up now
      </Button> : null}
    </div>
    {backups.failure === null ? null : <FieldError>{failureText(backups.failure, now)}</FieldError>}
    {backUp.isError ? <FieldError>{backUp.error.message}</FieldError> : null}
    <BackupList backups={backups.backups} restore={restoreGate.allowed && backups.origin !== null ? {
      organizationSlug, environment, origin: backups.origin, record: backups.bucket.record, volumeName, replaces, servers, taken,
    } : null} />
  </div>;
}
