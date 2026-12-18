import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { CopyButton } from "#/components/copy-button";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { Alert, AlertDescription } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { toErrorMessage } from "#/lib/error-message";
import { OPERATE_REFUSED } from "#/modules/machines/server-policy.hooks";
import { useRoleGate } from "#/modules/organization/members.queries";
import { serverLeftovers, useTrashOrphanRoot } from "#/modules/volume-run/volume-run.leftovers.queries";
import type { OrphanRootVolume } from "#/modules/volume-run/volume-run.leftovers.server";
import { bytesText } from "#/lib/size";

const WRITES = {
  true: "May hold writes no other server has",
  false: "Holds writes copied from another server",
  null: "Unknown whether it holds writes no other server has",
} as const;

/**
 * The copies and stranded roots deleted Volumes left on this Server. Slot leftovers show the command that deletes
 * exactly that copy; stranded roots can be moved to Trash to be restored into an environment or deleted.
 */
export function ServerLeftoversSection({ organizationSlug, server }: { organizationSlug: string; server: { id: string; name: string } }) {
  const { data } = useQuery(serverLeftovers(organizationSlug, server.id));
  const gate = useRoleGate(organizationSlug, "servers:operate", OPERATE_REFUSED);
  const trashRoot = useTrashOrphanRoot(organizationSlug, server.id);
  const [trashing, setTrashing] = useState<OrphanRootVolume | null>(null);
  const [error, setError] = useState<string | null>(null);

  const slots = data?.slots ?? [];
  const roots = data?.roots ?? [];
  if (slots.length === 0 && roots.length === 0) return null;

  return (
    <SettingsSection
      id="server-leftovers"
      title="Copies of deleted volumes"
      description="Kept when their volumes were deleted. Only you can delete them."
    >
      {slots.map((copy) => {
        const command = `ployz volume leftovers rm ${copy.docker_volume} --on ${server.name} --confirm ${copy.confirm}`;
        const taken = new Date(copy.newest.created_unix_seconds * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
        const size = copy.bound_bytes === null ? null : `up to ${bytesText(copy.bound_bytes)}`;
        return (
          <SettingsRow
            key={`${copy.docker_volume}-${copy.slot}`}
            label={<span className="font-mono">{copy.docker_volume}</span>}
            hint={[`Last snapshot ${taken}`, size, WRITES[`${copy.written_here}`]].filter((part) => part !== null).join(" · ")}
            commit="none"
            control={<CopyButton value={command} label="Copy delete command" showLabel variant="outline" size="sm" />}
          />
        );
      })}
      {roots.map((root) => {
        const size = root.bound_bytes === null ? null : `up to ${bytesText(root.bound_bytes)}`;
        return (
          <SettingsRow
            key={root.docker_volume}
            label={<span className="font-mono">{root.docker_volume}</span>}
            hint={["Not in any project", size].filter((part) => part !== null).join(" · ")}
            commit="none"
            control={(
              <Button
                variant="outline"
                size="sm"
                disabled={!gate.allowed}
                title={gate.reason}
                onClick={() => {
                  setError(null);
                  setTrashing(root);
                }}
              >
                Move to Trash
              </Button>
            )}
          />
        );
      })}
      <ConfirmDialog
        open={trashing !== null}
        onOpenChange={(open) => {
          if (!open) {
            setTrashing(null);
            setError(null);
          }
        }}
        title={trashing === null ? "" : `Move ${trashing.docker_volume} to Trash?`}
        description={trashing === null ? undefined : `Moves ${trashing.docker_volume} on ${server.name} into Trash, where you can restore it into an environment or delete it.`}
        failure={error === null ? undefined : <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
        actionLabel="Move to Trash"
        pendingLabel="Moving…"
        onConfirm={async () => {
          if (trashing === null) return;
          setError(null);
          try {
            await trashRoot.mutateAsync(trashing.docker_volume);
            toast(`${trashing.docker_volume} moved to Trash`);
            setTrashing(null);
          } catch (failed) {
            setError(toErrorMessage(failed, "Couldn't move that volume to Trash. Try again."));
          }
        }}
      />
    </SettingsSection>
  );
}
