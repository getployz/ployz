import type { MachineId } from "@ployz/sdk";
import { type ConfigCommand, type EnvironmentRef, type StageMove, type VolumeListing } from "#/modules/config-store/store-view-types";

export const DEFAULT_MAX_DOWNTIME_SECS = 20;

export type MoveAsk = {
  readonly environment: EnvironmentRef;
  readonly service: string;
  readonly volume: VolumeListing;
  readonly volumes: readonly VolumeListing[];
  readonly to: MachineId;
  readonly maxDowntimeSecs: number;
  readonly keepMirror: boolean;
};

export function stageMoveCommand(ask: MoveAsk): ConfigCommand {
  const mounted = ask.volumes.filter((other) => other.mounts.some((mount) => mount.service === ask.service));
  const command: StageMove = {
    id: crypto.randomUUID(),
    environment: ask.environment,
    service: ask.service,
    to: ask.to,
    max_downtime_secs: ask.maxDowntimeSecs,
    keep_mirror: ask.keepMirror,
  };
  if (mounted.length > 1) command.volume = ask.volume.name;
  return { command: "stage_move", ...command };
}

export function restoreVolumeCommand(ask: {
  readonly environment: EnvironmentRef;
  readonly volume: VolumeListing;
  readonly at: number;
  readonly keepAsNew: boolean;
  readonly machine: MachineId;
}): ConfigCommand {
  return {
    command: "restore_volume",
    id: crypto.randomUUID(),
    environment: ask.environment,
    volume: ask.volume.name,
    at: ask.at,
    keep_as_new: ask.keepAsNew,
    machine: ask.machine,
  };
}
