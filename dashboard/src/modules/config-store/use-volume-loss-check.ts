import type { DeletionCheck, DeletionItem } from "#/modules/config-store/deletion";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import type { StoreRefused } from "#/lib/refusal";
import { volumeLoss, type VolumeLoss } from "./store-volumes";

/** What the user accepts when they confirm a Volume loss: exactly the Volumes asked about, bound to the Store's version. */
export type VolumeAcceptance = Pick<VolumeLoss, "accept" | "version">;

/** A Volume loss as the dialog asks it, and whether any of it is a restore dropping writes rather than copies going. */
export type VolumeLossCheck = DeletionCheck<VolumeAcceptance> & { losesWrites: boolean };

/** Each Volume a Deploy loses, as its confirm lists it, with the Servers that hold it. */
function volumeLossItems(
  volumes: readonly { name: string; deletes: readonly { machine_id: string }[]; loss?: "data" | "writes"; after?: number }[],
  machineName: (id: string) => string | undefined,
): DeletionItem[] {
  return volumes.map((volume) => {
    const servers = volume.deletes.flatMap((held) => machineName(held.machine_id) ?? []).join(", ");
    const writes = volume.after === undefined && volume.loss === "writes" ? "recent changes" : "";
    const item: DeletionItem = { kind: "volume", name: volume.name, detail: [servers, writes].filter(Boolean).join(" · ") || undefined };
    if (volume.after !== undefined) item.lostAfter = new Date(volume.after * 1000);
    return item;
  });
}

/**
 * Reads a write's refusal as the deletion dialog asks it: for `confirmation_required`, each Volume whose data
 * goes, with the Servers holding it by name, and what to send back to accept exactly that; null for anything else.
 */
export function useVolumeLossCheck(organizationSlug: string) {
  const { machines } = useRuntimeLens(organizationSlug);
  return (refusal: StoreRefused): VolumeLossCheck | null => {
    const refused = volumeLoss(refusal);
    if (!refused) return null;
    const items = volumeLossItems(refused.volumes, (id) => machines.find((machine) => machine.id === id)?.name);
    return { items, evidence: { accept: refused.accept, version: refused.version }, losesWrites: refused.volumes.some((volume) => volume.loss === "writes") };
  };
}
