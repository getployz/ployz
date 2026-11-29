import { useState } from "react";
import { toast } from "sonner";
import type { EnvironmentRef } from "@ployz/sdk";
import { DeletionDialog } from "#/components/deletion-dialog";
import { type DeletionCheck } from "#/modules/config-store/deletion";
import { StoreRefused } from "#/lib/refusal";
import { useVolumeLossCheck } from "#/modules/config-store/use-volume-loss-check";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { environmentKey } from "#/modules/config-store/environment-ref";

/** The Volumes a shutdown accepts losing, at the version the Store asked about (none before it asked). */
type Acceptance = { accept: readonly string[]; version: string | null };

/**
 * Shutting a PR Environment down until its pull request's next push: it comes off the Servers and keeps its settings.
 * The Store asks before deleting Volume data, and the dialog names what goes.
 */
export function useStoreShutDown(organizationSlug: string, store: EnvironmentRef) {
  const writer = useStoreWriter(organizationSlug);
  const lossOf = useVolumeLossCheck(organizationSlug);
  const [loss, setLoss] = useState<DeletionCheck<Acceptance> | null>(null);
  const name = store.environment ?? "";

  async function shutDown({ accept, version }: Acceptance): Promise<DeletionCheck<Acceptance> | null> {
    try {
      await writer.commit({
        command: "admit", admit: "shut_down", id: crypto.randomUUID(), environment: store, version, accept_volume_loss: [...accept],
      }, ["confirmation_required"]);
      toast(`${name} is coming off the servers`, { description: "The pull request's next push brings it back." });
      return null;
    } catch (error) {
      const check = error instanceof StoreRefused ? lossOf(error) : null;
      return check && { items: check.items, evidence: check.evidence };
    }
  }

  return {
    start: async () => setLoss(await shutDown({ accept: [], version: null })),
    dialog: (
      <DeletionDialog
        open={loss !== null}
        onOpenChange={(open) => { if (!open) setLoss(null); }}
        title="Shutting down deletes data"
        place={environmentKey(store)}
        confirmLabel="Shut down"
        items={loss?.items}
        callbacks={{
          load: () => Promise.resolve(loss ?? { items: [], evidence: { accept: [], version: null } }),
          confirm: async (evidence) => (await shutDown(evidence)) ?? undefined,
        }}
      />
    ),
  };
}
