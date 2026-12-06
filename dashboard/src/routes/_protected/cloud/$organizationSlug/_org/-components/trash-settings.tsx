import { useState } from "react";
import { toast } from "sonner";
import { ArchiveRestoreIcon, LayersIcon, Trash2Icon } from "lucide-react";
import type { Trashed } from "@ployz/sdk";
import { DeletionDialog } from "#/components/deletion-dialog";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { TRASH_DAYS } from "#/modules/config-store/store-trash";
import { trashQuery, useStoreView } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { useRoleGate } from "#/modules/organization/members.queries";
import { refusalFor } from "#/modules/organization/permissions";

const when = (unixSeconds: number) =>
  new Date(unixSeconds * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

const placeOf = (entry: Trashed) => entry.environment === null ? entry.project : `${entry.project}/${entry.environment}`;

function entryHint(entry: Trashed) {
  const kind = entry.environment === null ? "Project" : "Environment";
  const state = entry.removing ? "Coming off your servers" : `Deleted ${when(entry.deleted_at)}`;
  return `${kind} · ${state} · Kept until ${when(entry.deletes_at)}`;
}

export function TrashSettings({ organizationSlug }: { organizationSlug: string }) {
  const listed = useStoreView(organizationSlug, trashQuery());
  if (!listed.ok) return null;
  const { entries } = listed.value;
  return (
    <SettingsSection id="trash" title="Trash" description={`Deleted projects and environments, kept for ${TRASH_DAYS} days.`}>
      {entries.length === 0 ? <SettingsEmpty title="Trash is empty" /> : (
        <SettingsList label="Trash entries">
          {entries.map((entry) => <TrashEntry key={placeOf(entry)} organizationSlug={organizationSlug} entry={entry} />)}
        </SettingsList>
      )}
    </SettingsSection>
  );
}

function TrashEntry({ organizationSlug, entry }: { organizationSlug: string; entry: Trashed }) {
  const writer = useStoreWriter(organizationSlug);
  const restoreGate = useRoleGate(organizationSlug, "changes:deploy", refusalFor("changes:deploy"));
  const deleteGate = useRoleGate(organizationSlug, "trash:delete", refusalFor("trash:delete", "delete it"));
  const [restoring, setRestoring] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const place = placeOf(entry);
  const target = { project: entry.project, environment: entry.environment };

  async function restore() {
    setRestoring(true);
    await writer.commit({ command: "cancel_removal", ...target }).catch(() => undefined);
    setRestoring(false);
  }

  return (
    <SettingsListItem
      media={<LayersIcon />}
      label={<span className="font-mono">{place}</span>}
      hint={entryHint(entry)}
      commit="none"
      actions={(
        <>
          <Button variant="outline" size="sm" disabled={!restoreGate.allowed || restoring} title={restoreGate.reason} onClick={() => void restore()}>
            {restoring ? <Spinner data-icon="inline-start" /> : <ArchiveRestoreIcon data-icon="inline-start" />}
            Restore
          </Button>
          <Button variant="destructive" size="sm" disabled={!deleteGate.allowed || restoring || entry.removing} title={entry.removing ? "Coming off your servers" : deleteGate.reason} onClick={() => setDeleting(true)}>
            <Trash2Icon data-icon="inline-start" />
            Delete
          </Button>
          <DeletionDialog
            open={deleting}
            onOpenChange={setDeleting}
            title={`Delete ${place} for good?`}
            place={place}
            confirmLabel="Delete"
            sentence={() => <>You can't restore <span className="text-foreground">{place}</span> after this.</>}
            callbacks={{
              load: async () => ({ items: [], evidence: null }),
              confirm: async () => {
                await writer.commit({ command: "delete_now", ...target });
                toast(`${place} deleted`);
              },
            }}
          />
        </>
      )}
    />
  );
}
