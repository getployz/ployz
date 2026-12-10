import { useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { ArchiveRestoreIcon, FileQuestionIcon, HardDriveIcon, Trash2Icon } from "lucide-react";
import type { TrashEntry, TrashList } from "@ployz/sdk";
import { DeletionDialog } from "#/components/deletion-dialog";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { toErrorMessage } from "#/lib/error-message";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { OPERATE_REFUSED } from "#/modules/machines/server-policy.hooks";
import { bytesText } from "#/modules/metrics/metric-chart-data";
import { useRoleGate } from "#/modules/organization/members.queries";
import { keptAnswer, serverDistrust, type Kept } from "#/modules/passkeys/kept-answer";
import { passkeyFailure, ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { PasskeyDeclined, problemOf } from "#/modules/passkeys/passkey-statement";
import { approvedTrash } from "#/modules/trash/trash-approval";
import type { Approval } from "#/modules/passkeys/browser-session";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { emptyServerTrashServerFn, restoreServerTrashServerFn } from "#/modules/trash/trash.functions";
import { serverTrash, serverTrashKey } from "#/modules/trash/trash.queries";

const KIND = { root: "Volume", slot: "Mirror or old copy", copy: "Mirror's earlier data" } as const;

const entries = (count: number) => (count === 1 ? "1 entry" : `${count} entries`);

/** The names of `ids` in `trash`, as a toast or a dialog names them: one by its name, more by their count. */
const nameOf = (trash: TrashList, ids: readonly string[]) =>
  ids.length === 1 ? (trash.entries.find((entry) => entry.id === ids[0])?.name ?? ids[0]) : entries(ids.length);

const when = (unixSeconds: number) =>
  new Date(unixSeconds * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

/** What an entry is, its size, when it was deleted and when the Trash deletes it for good. */
function entryHint(entry: TrashEntry) {
  const kind = entry.restoring ? `${KIND[entry.place]} · Restoring` : KIND[entry.place];
  return `${kind} · ${bytesText(entry.used_bytes)} · Deleted ${when(entry.trashed_at)} · Kept until ${when(entry.expires_at)}`;
}

/**
 * The deleted Volume data this Server keeps for 7 days. A person picks entries and restores them or deletes them for
 * good, each time with their passkey, which approves exactly those entries on this Server and nothing else.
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
  return <TrashEntries organizationSlug={organizationSlug} server={server} trash={data.trash} />;
}

const DESCRIPTION = "Deleted volume data, kept for 7 days.";

function TrashEntries({ organizationSlug, server, trash }: { organizationSlug: string; server: { id: string; name: string }; trash: TrashList }) {
  const queryClient = useQueryClient();
  const gate = useRoleGate(organizationSlug, "servers:operate", OPERATE_REFUSED);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [emptying, setEmptying] = useState(false);
  const chosen = trash.entries.filter((entry) => picked.has(entry.id));
  const ids = chosen.map((entry) => entry.id);
  const settle = () => {
    setPicked(new Set());
    return queryClient.invalidateQueries({ queryKey: serverTrashKey(organizationSlug, server.id) });
  };
  const owner = useSessionOwner(organizationSlug);
  const approved = useRef<Kept<Approval<string>> | null>(null);
  const restore = useMutation({
    mutationFn: async () => {
      approved.current = await keptAnswer(approved.current, ids.join(), () => approvedTrash(queryClient, organizationSlug, owner, server.id, "restore", ids));
      return approved.current.answer.send((approval) => restoreServerTrashServerFn({ data: { organizationSlug, machineId: server.id, approval } }))
        .catch((error) => { throw serverDistrust(error); });
    },
    onError: (error) => {
      if (error instanceof PasskeyDeclined) approved.current = null;
    },
    onSuccess: async ({ restored, failed }) => {
      approved.current = null;
      if (restored.length > 0) toast(restored.length === 1 ? `${restored[0]?.name} restored` : `${entries(restored.length)} restored`);
      for (const failure of failed) toast.error(`Couldn't restore ${nameOf(trash, [failure.id])}`, { description: failure.reason });
      await settle();
    },
  });
  const toggle = (id: string, on: boolean) => setPicked((current) => {
    const next = new Set(current);
    if (on) next.add(id); else next.delete(id);
    return next;
  });
  const busy = restore.isPending || emptying;
  const idle = ids.length === 0 || !gate.allowed || busy;
  const empty = trash.entries.length === 0 && trash.unreadable.length === 0;
  return (
    <SettingsSection
      id="server-trash"
      title="Trash"
      description={DESCRIPTION}
      action={empty ? undefined : (
        <>
          <Button variant="outline" size="sm" disabled={idle} title={gate.reason} onClick={() => restore.mutate()}>
            {restore.isPending ? <Spinner data-icon="inline-start" /> : <ArchiveRestoreIcon data-icon="inline-start" />}
            Restore
          </Button>
          <Button variant="destructive" size="sm" disabled={idle} title={gate.reason} onClick={() => setEmptying(true)}>
            <Trash2Icon data-icon="inline-start" />
            Delete
          </Button>
        </>
      )}
    >
      {restore.isError && problemOf(restore.error, (error) => toErrorMessage(error, "Something went wrong. Try again.")).cancelled !== true ? (
        <SettingsRow label="Couldn't restore" hint={<ProblemAlert problem={problemOf(restore.error, (error) => toErrorMessage(error, "Something went wrong. Try again."))} organizationSlug={organizationSlug} from="trash" />} commit="none" />
      ) : null}
      {empty ? <SettingsEmpty title="Trash is empty" /> : (
        <SettingsList label="Trash entries">
          {trash.entries.map((entry) => (
            <SettingsListItem
              key={entry.id}
              pick
              media={<HardDriveIcon />}
              label={<span className="font-mono">{entry.name}</span>}
              hint={entryHint(entry)}
              commit="none"
              actions={(
                <Checkbox
                  checked={picked.has(entry.id)}
                  disabled={busy}
                  onCheckedChange={(on) => toggle(entry.id, on)}
                />
              )}
            />
          ))}
          {trash.unreadable.map((entry) => (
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
      <DeletionDialog
        open={emptying}
        onOpenChange={setEmptying}
        title={`Delete ${nameOf(trash, ids)}?`}
        place={server.name}
        confirmLabel="Delete"
        pendingLabel="Deleting…"
        failed={passkeyFailure({ organizationSlug, from: "trash" })}
        callbacks={{
          load: async () => ({ items: chosen.map((entry) => ({ kind: "volume" as const, name: entry.name, detail: bytesText(entry.used_bytes) })), evidence: ids }),
          approve: async (named) => {
            const approved = await approvedTrash(queryClient, organizationSlug, owner, server.id, "empty", named);
            return async () => {
              const emptied = await approved.send((approval) => emptyServerTrashServerFn({ data: { organizationSlug, machineId: server.id, approval } }))
                .catch((error) => { throw serverDistrust(error); });
              await settle();
              if (emptied.failed.length > 0) throw new Error(emptied.failed.map((failure) => `Couldn't delete ${nameOf(trash, [failure.id])}: ${failure.reason}`).join(" "));
              toast(`${nameOf(trash, emptied.emptied)} deleted`);
            };
          },
        }}
      />
    </SettingsSection>
  );
}
