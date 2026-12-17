import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import type { Places } from "@ployz/sdk";

const NEW_DATA = "To run it now, restore a backup into a new volume.";

export function VolumeRecovery({ places, service }: { places: Places; service: string | null }) {
  const handedTo = places.handed_to !== null && !places.handed_to.answering ? places.handed_to.server : null;
  const down = handedTo ?? (places.server === null ? places.silent[0]?.server ?? null : null);
  if (down === null || service === null) return null;
  return <Alert variant="destructive">
    <AlertTitle>{handedTo !== null ? `${service} is stopped: handed to ${down}, which isn't answering` : `${down} isn't answering · ${service} is stopped`}</AlertTitle>
    <AlertDescription>{handedTo !== null
      ? `${down} may still write, so ${service} starts nowhere else. When ${down} answers, Deploy again to finish the move. ${NEW_DATA}`
      : `${down} may still write, so ${service} starts nowhere else. When ${down} answers, ${service} starts again with nothing lost, and you can move it. ${NEW_DATA}`}</AlertDescription>
  </Alert>;
}
