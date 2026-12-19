import { Suspense, useState } from "react";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { HardDriveIcon, Trash2Icon } from "lucide-react";
import { DeletionDialog } from "#/components/deletion-dialog";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { bytesText } from "#/lib/size";
import { useRoleGate } from "#/modules/organization/members.queries";
import { serverDistrust } from "#/modules/passkeys/kept-answer";
import { passkeyFailure } from "#/modules/passkeys/passkey-problem";
import { approvedTrash } from "#/modules/trash/trash-approval";
import { type EnrichedTrashEntry, restoresWithScopeDeploy, trashEntryTitle } from "#/modules/trash/trash-owner";
import { emptyServerTrashServerFn } from "#/modules/trash/trash.functions";
import { organizationTrash, organizationTrashKey, serverTrashKey } from "#/modules/trash/trash.queries";

const when = (unixSeconds: number) =>
  new Date(unixSeconds * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

export function TrashSettings({ organizationSlug }: { organizationSlug: string }) {
  return (
    <Suspense fallback={<DeletedVolumesSkeleton />}>
      <DeletedVolumesSection organizationSlug={organizationSlug} />
    </Suspense>
  );
}

function DeletedVolumesSection({ organizationSlug }: { organizationSlug: string }) {
  const queryClient = useQueryClient();
  const { data } = useSuspenseQuery(organizationTrash(organizationSlug));
  const operateGate = useRoleGate(organizationSlug, "servers:operate");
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
              const approval = await approvedTrash(queryClient, organizationSlug, target.server.id, "empty", named);
              return async () => {
                const emptied = await emptyServerTrashServerFn({ data: { organizationSlug, machineId: target.server.id, approval } })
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
