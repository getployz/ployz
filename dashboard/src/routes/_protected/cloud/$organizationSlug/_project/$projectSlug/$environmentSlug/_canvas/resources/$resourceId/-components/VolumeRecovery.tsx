import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import type { Places } from "@ployz/sdk";

export function VolumeRecovery({ places, service }: { places: Places; service: string | null }) {
  const handedTo = places.handed_to !== null && !places.handed_to.answering ? places.handed_to.server : null;
  const down = handedTo ?? (places.server === null ? places.silent[0]?.server ?? null : null);
  if (down === null || service === null) return null;
  return <Alert variant="destructive">
    <AlertTitle>{down} isn't answering</AlertTitle>
    <AlertDescription>
      {service} may still be writing on {down}. {handedTo !== null
        ? "Deploy again when it answers to finish the move."
        : "Restore contact with the server before moving the service."} To recover a separate copy, restore a backup into a new volume.
    </AlertDescription>
  </Alert>;
}
