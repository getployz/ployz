import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { EnvironmentRef, VolumeListing } from "@ployz/sdk";
import { SettingsRow } from "#/components/settings/settings-section";
import { FieldError } from "#/components/ui/field";
import { environmentKey } from "#/modules/config-store/environment-ref";
import { invalidateViews } from "#/modules/config-store/store-view.queries";
import { gigabytes, volumeStorage } from "#/modules/config-store/store-volumes";
import { useStoreWriter, type Write } from "#/modules/config-store/store-write";
import { resizeVolumeServerFn } from "#/modules/volumes/volumes.functions";
import { ServiceSettingInput } from "#/components/settings/ServiceSettingInput";

const gb = (bytes: number) => `${gigabytes(bytes)} GB`;

type Verdict =
  | { readonly kind: "settled" }
  /** The size the Servers hold, over a restored revision that asks for less: staged back, not resized. */
  | { readonly kind: "restage" }
  | { readonly kind: "refused"; readonly message: string }
  | { readonly kind: "grow"; readonly to: number };

function verdictOf(volume: string, recorded: number, working: number, requested: number): Verdict {
  if (requested < recorded) return { kind: "refused", message: `${volume} is deployed at ${gb(recorded)}; this panel can't shrink it. Use ployz volume set ${volume} --size ${gigabytes(requested)}.` };
  if (requested === recorded) return working === recorded ? { kind: "settled" } : { kind: "restage" };
  return { kind: "grow", to: requested };
}

/** A deployed Managed Volume's size: a grow is set on the Server that writes it, then recorded. */
export function StoreVolumeSize({ organizationSlug, environment, volume, recorded }: {
  organizationSlug: string;
  environment: EnvironmentRef;
  volume: VolumeListing;
  recorded: number;
}) {
  const writer = useStoreWriter(organizationSlug);
  const queryClient = useQueryClient();
  const working = volume.storage.kind === "provisioned" ? volume.storage.maximumBytes : recorded;
  const [growingTo, setGrowingTo] = useState<number | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const restoredSmaller = working < recorded;

  const verdict = (raw: string) => {
    const typed = volumeStorage(true, raw);
    return typed?.kind === "provisioned" ? verdictOf(volume.name, recorded, working, typed.maximumBytes) : null;
  };

  function commit(raw: string): Write {
    setFailure(null);
    const next = verdict(raw);
    if (next?.kind === "restage") {
      return writer.commit({ command: "set_volume_storage", environment, volume: volume.name, storage: { kind: "provisioned", maximumBytes: recorded } });
    }
    if (next?.kind !== "grow") return Promise.resolve();
    return grow(next.to);
  }

  async function grow(to: number) {
    setGrowingTo(to);
    try {
      await resizeVolumeServerFn({ data: { organizationSlug, volumeId: volume.id, environment, maximumBytes: to } });
      await invalidateViews(queryClient, organizationSlug, new Set([environmentKey(environment)]));
    } catch (error) {
      setFailure(error instanceof Error ? error.message : `Could not grow ${volume.name}.`);
    } finally {
      setGrowingTo(null);
    }
  }

  const hint = growingTo !== null
    ? `Growing to ${gb(growingTo)}…`
    : restoredSmaller
    ? `A restored revision asks for ${gb(working)}; the servers keep ${gb(recorded)}. Enter ${gigabytes(recorded)} to keep it.`
    : "Grows live on the server that writes it. Can't shrink here.";

  return (
    <SettingsRow label="Storage limit" hint={hint} commit="confirm" control={(
      <ServiceSettingInput ariaLabel="Storage limit" inputMode="decimal" suffix="GB" disabled={growingTo !== null}
        value={gigabytes(Math.min(working, recorded))} isChanged={restoredSmaller}
        validate={(raw) => {
          const next = verdict(raw);
          return next === null ? "Enter at least 0.001 GB." : next.kind === "refused" ? next.message : null;
        }}
        onCommit={commit} />
    )}>
      {failure ? <FieldError>{failure}</FieldError> : null}
    </SettingsRow>
  );
}
