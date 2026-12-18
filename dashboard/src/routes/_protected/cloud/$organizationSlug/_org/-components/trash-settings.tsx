import { Suspense, useState } from "react";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { ArchiveRestoreIcon, HardDriveIcon, LayersIcon, Trash2Icon } from "lucide-react";
import type { Trashed } from "@ployz/sdk";
import { DeletionDialog } from "#/components/deletion-dialog";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { TRASH_DAYS } from "#/modules/config-store/store-trash";
import { trashQuery, useStoreView } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { OPERATE_REFUSED } from "#/modules/machines/server-policy.hooks";
import { bytesText } from "#/modules/metrics/metric-chart-data";
import { useRoleGate } from "#/modules/organization/members.queries";
import { refusalFor } from "#/modules/organization/permissions";
import { serverDistrust } from "#/modules/passkeys/kept-answer";
import { passkeyFailure } from "#/modules/passkeys/passkey-problem";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { RestoreTrashIntoDialog } from "#/modules/trash/restore-trash-dialog";
import { approvedTrash } from "#/modules/trash/trash-approval";
import { type EnrichedTrashEntry, restoresWithScopeDeploy, trashEntryTitle } from "#/modules/trash/trash-owner";
import { emptyServerTrashServerFn } from "#/modules/trash/trash.functions";
import { organizationTrash, organizationTrashKey, serverTrashKey } from "#/modules/trash/trash.queries";

const when = (unixSeconds: number) =>
  new Date(unixSeconds * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

const placeOf = (entry: Trashed) => entry.environment === null ? entry.project : `${entry.project}/${entry.environment}`;

function matchingScopeVolumes(entry: Trashed, serverEntries: readonly EnrichedTrashEntry[]): readonly EnrichedTrashEntry[] {
  return serverEntries.filter((candidate) => {
    if (!restoresWithScopeDeploy(candidate) || candidate.owner.kind !== "trashed_scope") return false;
    if (candidate.owner.project !== entry.project) return false;
    return entry.environment === null ? true : candidate.owner.targetEnvironment === entry.environment;
  });
}

function entryHint(entry: Trashed, volumes: readonly EnrichedTrashEntry[]) {
  const kind = entry.environment === null ? "Project" : "Environment";
  const state = entry.removing ? "Coming off your servers" : `Deleted ${when(entry.deleted_at)}`;
  const parts = [kind, state, `Kept until ${when(entry.deletes_at)}`];
  if (volumes.length > 0) {
    const servers = [...new Set(volumes.map((item) => item.server.name))].join(", ");
    const totalBytes = volumes.reduce((sum, item) => sum + item.entry.used_bytes, 0);
    const count = volumes.length === 1 ? "1 volume" : `${volumes.length} volumes`;
    const verb = volumes.length === 1 ? "comes" : "come";
    parts.push(`${count} on ${servers} (${bytesText(totalBytes)}) ${verb} back on deploy`);
  }
  return parts.join(" · ");
}

export function TrashSettings({ organizationSlug }: { organizationSlug: string }) {
  const listed = useStoreView(organizationSlug, trashQuery());
  const { data: orgTrash } = useQuery(organizationTrash(organizationSlug));
  if (!listed.ok) return null;
  const { entries } = listed.value;
  const serverEntries = orgTrash?.entries ?? [];

  return (
    <div className="flex flex-col gap-8">
      <SettingsSection
        id="trash"
        title="Projects and environments"
        description={`Deleted projects and environments, kept for ${TRASH_DAYS} days.`}
      >
        {entries.length === 0 ? <SettingsEmpty title="Trash is empty" /> : (
          <SettingsList label="Trashed projects and environments">
            {entries.map((entry) => (
              <TrashEntryRow
                key={placeOf(entry)}
                organizationSlug={organizationSlug}
                entry={entry}
                volumes={matchingScopeVolumes(entry, serverEntries)}
              />
            ))}
          </SettingsList>
        )}
      </SettingsSection>
      <Suspense fallback={<DeletedVolumesSkeleton />}>
        <DeletedVolumesSection organizationSlug={organizationSlug} />
      </Suspense>
    </div>
  );
}

function TrashEntryRow({
  organizationSlug,
  entry,
  volumes,
}: {
  organizationSlug: string;
  entry: Trashed;
  volumes: readonly EnrichedTrashEntry[];
}) {
  const queryClient = useQueryClient();
  const writer = useStoreWriter(organizationSlug);
  const restoreGate = useRoleGate(organizationSlug, "changes:deploy", refusalFor("changes:deploy"));
  const deleteGate = useRoleGate(organizationSlug, "trash:delete", refusalFor("trash:delete", "delete it"));
  const [restoring, setRestoring] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const place = placeOf(entry);
  const target = { project: entry.project, environment: entry.environment };

  async function restore() {
    setRestoring(true);
    const written = await writer.commit({ command: "cancel_removal", ...target }).catch(() => undefined);
    if (written !== undefined) {
      await queryClient.invalidateQueries({ queryKey: organizationTrashKey(organizationSlug) });
    }
    setRestoring(false);
  }

  return (
    <SettingsListItem
      media={<LayersIcon />}
      label={place}
      hint={entryHint(entry, volumes)}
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
                await queryClient.invalidateQueries({ queryKey: organizationTrashKey(organizationSlug) });
                toast(`${place} deleted`);
              },
            }}
          />
        </>
      )}
    />
  );
}

function DeletedVolumesSection({ organizationSlug }: { organizationSlug: string }) {
  const queryClient = useQueryClient();
  const { data } = useSuspenseQuery(organizationTrash(organizationSlug));
  const operateGate = useRoleGate(organizationSlug, "servers:operate", OPERATE_REFUSED);
  const owner = useSessionOwner(organizationSlug);
  const [restoring, setRestoring] = useState<EnrichedTrashEntry | null>(null);
  const [deleting, setDeleting] = useState<EnrichedTrashEntry | null>(null);

  const standalone = data.entries.filter((item) => !restoresWithScopeDeploy(item));
  const { unreadableServers } = data;
  const empty = standalone.length === 0 && unreadableServers.length === 0;

  return (
    <SettingsSection
      id="deleted-volumes"
      title="Deleted volumes"
      description="Deleted volume data on your servers, kept for 7 days."
    >
      {empty ? <SettingsEmpty title="No deleted volumes" /> : (
        <>
          {standalone.length > 0 ? (
            <SettingsList label="Deleted volumes">
              {standalone.map((item) => {
                const { title, isMachineName } = trashEntryTitle(item.entry, item.owner);
                const ownerLabel = item.owner.kind === "live_environment"
                  ? `${item.owner.project} / ${item.owner.environment}`
                  : item.owner.kind === "trashed_scope"
                    ? `${item.owner.project} / ${item.owner.targetEnvironment} (in Trash)`
                    : "Project deleted for good";
                const restoreTitle = item.entry.restoring
                  ? "Already being restored in place."
                  : !item.server.canRestoreInto
                    ? `Upgrade ${item.server.name} to restore into an environment.`
                    : operateGate.reason;
                const hintParts = [ownerLabel];
                if (item.entry.place === "slot") hintParts.push("Mirror or old copy");
                if (item.entry.place === "copy") hintParts.push("Mirror's earlier data");
                if (item.entry.restoring) hintParts.push("Restoring");
                hintParts.push(
                  item.server.name,
                  bytesText(item.entry.used_bytes),
                  `Deleted ${when(item.entry.trashed_at)}`,
                  `Kept until ${when(item.entry.expires_at)}`,
                );
                const hint = hintParts.join(" · ");
                return (
                  <SettingsListItem
                    key={`${item.server.id}:${item.entry.id}`}
                    media={<HardDriveIcon />}
                    label={isMachineName ? <span className="font-mono">{title}</span> : title}
                    hint={hint}
                    commit="none"
                    actions={(
                      <>
                        <Button
                          variant="outline"
                          size="sm"
                          disabled={item.entry.restoring || !item.server.canRestoreInto || !operateGate.allowed}
                          title={restoreTitle}
                          onClick={() => setRestoring(item)}
                        >
                          <ArchiveRestoreIcon data-icon="inline-start" />
                          Restore…
                        </Button>
                        <Button
                          variant="destructive"
                          size="sm"
                          disabled={!operateGate.allowed}
                          title={operateGate.reason}
                          onClick={() => setDeleting(item)}
                        >
                          <Trash2Icon data-icon="inline-start" />
                          Delete
                        </Button>
                      </>
                    )}
                  />
                );
              })}
            </SettingsList>
          ) : null}
          {unreadableServers.length > 0 ? (
            <SettingsRow
              label="Some servers couldn't load"
              hint={unreadableServers.map((server) => `${server.name}: ${server.message}`).join(" · ")}
              commit="none"
            />
          ) : null}
        </>
      )}
      {restoring === null ? null : (
        <RestoreTrashIntoDialog
          organizationSlug={organizationSlug}
          target={restoring}
          onClose={() => setRestoring(null)}
        />
      )}
      {deleting === null ? null : (
        <DeletionDialog
          open
          onOpenChange={(open) => { if (!open) setDeleting(null); }}
          title={`Delete ${trashEntryTitle(deleting.entry, deleting.owner).title}?`}
          place={deleting.server.name}
          confirmLabel="Delete"
          pendingLabel="Deleting…"
          failed={passkeyFailure({ organizationSlug, from: "trash" })}
          callbacks={{
            load: async () => ({
              items: [{ kind: "volume" as const, name: deleting.entry.name, detail: bytesText(deleting.entry.used_bytes) }],
              evidence: [deleting.entry.id],
            }),
            approve: async (named) => {
              const target = deleting;
              const approved = await approvedTrash(queryClient, organizationSlug, owner, target.server.id, "empty", named);
              return async () => {
                const emptied = await approved
                  .send((approval) => emptyServerTrashServerFn({ data: { organizationSlug, machineId: target.server.id, approval } }))
                  .catch((error) => { throw serverDistrust(error); });
                await Promise.all([
                  queryClient.invalidateQueries({ queryKey: organizationTrashKey(organizationSlug) }),
                  queryClient.invalidateQueries({ queryKey: serverTrashKey(organizationSlug, target.server.id) }),
                ]);
                if (emptied.failed.length > 0) {
                  throw new Error(emptied.failed.map((failure) => `Couldn't delete ${target.entry.name}: ${failure.reason}`).join(" "));
                }
                toast(`${trashEntryTitle(target.entry, target.owner).title} deleted`);
                setDeleting(null);
              };
            },
          }}
        />
      )}
    </SettingsSection>
  );
}

function DeletedVolumesSkeleton() {
  return (
    <div aria-hidden="true" className="flex flex-col gap-2">
      <Skeleton className="h-4 w-32" />
      <Skeleton className="h-14 w-full rounded-lg" />
      <Skeleton className="h-14 w-full rounded-lg" />
    </div>
  );
}
