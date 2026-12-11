import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { toast } from "sonner";
import { ArchiveRestoreIcon, FileQuestionIcon, HardDriveIcon, Trash2Icon } from "lucide-react";
import type { UnreadableTrash } from "@ployz/sdk";
import { DeletionDialog } from "#/components/deletion-dialog";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Skeleton } from "#/components/ui/skeleton";
import { OPERATE_REFUSED } from "#/modules/machines/server-policy.hooks";
import { bytesText } from "#/modules/metrics/metric-chart-data";
import { useRoleGate } from "#/modules/organization/members.queries";
import { serverDistrust } from "#/modules/passkeys/kept-answer";
import { passkeyFailure } from "#/modules/passkeys/passkey-problem";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { RestoreTrashIntoDialog } from "#/modules/trash/restore-trash-dialog";
import { approvedTrash } from "#/modules/trash/trash-approval";
import { type EnrichedTrashEntry, restoresWithScopeDeploy, trashEntryTitle } from "#/modules/trash/trash-owner";
import { emptyServerTrashServerFn } from "#/modules/trash/trash.functions";
import { organizationTrashKey, serverTrash, serverTrashKey } from "#/modules/trash/trash.queries";

const COPY_KIND = { slot: "Mirror or old copy", copy: "Mirror's earlier data" } as const;

const countText = (count: number) => (count === 1 ? "1 entry" : `${count} entries`);

/** The names of `ids` in `entries`, as a toast or a dialog names them: one by its title, more by their count. */
const nameOf = (entries: readonly EnrichedTrashEntry[], ids: readonly string[]) => {
  if (ids.length !== 1) return countText(ids.length);
  const found = entries.find((item) => item.entry.id === ids[0]);
  return found === undefined ? (ids[0] ?? "") : trashEntryTitle(found.entry, found.owner).title;
};

const when = (unixSeconds: number) =>
  new Date(unixSeconds * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

function ownerHint(item: EnrichedTrashEntry): string {
  switch (item.owner.kind) {
    case "trashed_scope":
      return item.owner.environment === null
        ? `Project ${item.owner.project} is in Trash`
        : `${item.owner.project} / ${item.owner.environment} is in Trash`;
    case "live_environment":
      return `${item.owner.project} / ${item.owner.environment}`;
    case "deleted_project":
      return "Project deleted for good";
  }
}

/** Owner status, copy kind (when not a root), size, when it was deleted and when the Trash deletes it for good. */
function entryHint(item: EnrichedTrashEntry) {
  const { entry } = item;
  const parts = [ownerHint(item)];
  if (entry.place !== "root") parts.push(COPY_KIND[entry.place]);
  if (entry.restoring) parts.push("Restoring");
  parts.push(bytesText(entry.used_bytes));
  parts.push(`Deleted ${when(entry.trashed_at)}`);
  parts.push(`Kept until ${when(entry.expires_at)}`);
  return parts.join(" · ");
}

/**
 * The deleted Volume data this Server keeps for 7 days. Reclaiming disk space selects entries to delete for good;
 * restoring routes to Organization Settings → Trash for trashed projects/environments or opens Restore into an environment.
 */
export function ServerTrashSection({ organizationSlug, server }: { organizationSlug: string; server: { id: string; name: string } }) {
  const { data } = useQuery(serverTrash(organizationSlug, server.id));
  if (data === undefined) {
    return (
      <SettingsSection id="server-trash" title="Trash" description={DESCRIPTION}>
        <Skeleton aria-hidden="true" className="h-14 w-full rounded-lg" />
      </SettingsSection>
    );
  }
  if (data.kind === "unread") {
    return (
      <SettingsSection id="server-trash" title="Trash" description={DESCRIPTION}>
        <SettingsRow label="Trash couldn't load" hint={data.message} commit="none" />
      </SettingsSection>
    );
  }
  return (
    <TrashEntries
      organizationSlug={organizationSlug}
      server={server}
      entries={data.entries}
      unreadable={data.unreadable}
    />
  );
}

const DESCRIPTION = "Deleted volume data, kept for 7 days.";

function TrashEntries({
  organizationSlug,
  server,
  entries,
  unreadable,
}: {
  organizationSlug: string;
  server: { id: string; name: string };
  entries: readonly EnrichedTrashEntry[];
  unreadable: readonly UnreadableTrash[];
}) {
  const queryClient = useQueryClient();
  const gate = useRoleGate(organizationSlug, "servers:operate", OPERATE_REFUSED);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [emptying, setEmptying] = useState(false);
  const [restoring, setRestoring] = useState<EnrichedTrashEntry | null>(null);
  const chosen = entries.filter((item) => picked.has(item.entry.id));
  const ids = chosen.map((item) => item.entry.id);
  const settle = () => {
    setPicked(new Set());
    return Promise.all([
      queryClient.invalidateQueries({ queryKey: serverTrashKey(organizationSlug, server.id) }),
      queryClient.invalidateQueries({ queryKey: organizationTrashKey(organizationSlug) }),
    ]);
  };
  const owner = useSessionOwner(organizationSlug);
  const toggle = (id: string, on: boolean) => setPicked((current) => {
    const next = new Set(current);
    if (on) next.add(id); else next.delete(id);
    return next;
  });
  const idle = ids.length === 0 || !gate.allowed || emptying;
  const empty = entries.length === 0 && unreadable.length === 0;

  return (
    <SettingsSection
      id="server-trash"
      title="Trash"
      description={DESCRIPTION}
      action={empty ? undefined : (
        <Button variant="destructive" size="sm" disabled={idle} title={gate.reason} onClick={() => setEmptying(true)}>
          <Trash2Icon data-icon="inline-start" />
          Delete
        </Button>
      )}
    >
      {empty ? <SettingsEmpty title="Trash is empty" /> : (
        <SettingsList label="Trash entries">
          {entries.map((item) => {
            const { title, isMachineName } = trashEntryTitle(item.entry, item.owner);
            const restoreTitle = item.entry.restoring
              ? "Already being restored in place."
              : !item.server.canRestoreInto
                ? `Upgrade ${server.name} to restore into an environment.`
                : gate.reason;
            return (
              <SettingsListItem
                key={item.entry.id}
                media={<HardDriveIcon />}
                label={isMachineName ? <span className="font-mono">{title}</span> : title}
                hint={entryHint(item)}
                commit="none"
                actions={(
                  <>
                    {restoresWithScopeDeploy(item) ? (
                      <Button
                        variant="outline"
                        size="sm"
                        nativeButton={false}
                        render={<Link to="/cloud/$organizationSlug/~/settings" params={{ organizationSlug }} search={{ section: "trash" }} />}
                      >
                        Open Trash
                      </Button>
                    ) : (
                      <Button
                        variant="outline"
                        size="sm"
                        disabled={item.entry.restoring || !item.server.canRestoreInto || !gate.allowed || emptying}
                        title={restoreTitle}
                        onClick={() => setRestoring(item)}
                      >
                        <ArchiveRestoreIcon data-icon="inline-start" />
                        Restore…
                      </Button>
                    )}
                    <Checkbox
                      aria-label={`Select ${title}`}
                      checked={picked.has(item.entry.id)}
                      disabled={emptying}
                      onCheckedChange={(on) => toggle(item.entry.id, on)}
                    />
                  </>
                )}
              />
            );
          })}
          {unreadable.map((entry) => (
            <SettingsListItem
              key={entry.id}
              media={<FileQuestionIcon />}
              label={<span className="font-mono">{entry.id}</span>}
              hint={`Unreadable · ${bytesText(entry.used_bytes)} · ${entry.reason}`}
              commit="none"
            />
          ))}
        </SettingsList>
      )}
      {restoring === null ? null : (
        <RestoreTrashIntoDialog
          organizationSlug={organizationSlug}
          target={restoring}
          onClose={() => setRestoring(null)}
        />
      )}
      <DeletionDialog
        open={emptying}
        onOpenChange={setEmptying}
        title={`Delete ${nameOf(entries, ids)}?`}
        place={server.name}
        confirmLabel="Delete"
        pendingLabel="Deleting…"
        failed={passkeyFailure({ organizationSlug, from: "trash" })}
        callbacks={{
          load: async () => ({
            items: chosen.map((item) => ({ kind: "volume" as const, name: item.entry.name, detail: bytesText(item.entry.used_bytes) })),
            evidence: ids,
          }),
          approve: async (named) => {
            const approved = await approvedTrash(queryClient, organizationSlug, owner, server.id, "empty", named);
            return async () => {
              const emptied = await approved.send((approval) => emptyServerTrashServerFn({ data: { organizationSlug, machineId: server.id, approval } }))
                .catch((error) => { throw serverDistrust(error); });
              await settle();
              if (emptied.failed.length > 0) throw new Error(emptied.failed.map((failure) => `Couldn't delete ${nameOf(entries, [failure.id])}: ${failure.reason}`).join(" "));
              toast(`${nameOf(entries, emptied.emptied)} deleted`);
            };
          },
        }}
      />
    </SettingsSection>
  );
}
