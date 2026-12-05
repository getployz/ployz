import type { ConfigCommand, EnvironmentRef, MachineId, StageMove, VolumeListing } from "@ployz/sdk";
import { uniqueName } from "#/modules/config-store/store-services";

/** The downtime a move may estimate before it stops its Service, unless the person sets another. */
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

/**
 * Stage `service`'s move to `to` for the next Deploy, as `ployz service move` does: a new Volume the move fills from its
 * Mirror there, mounted where the old one was. Names `volume` only when the Service mounts more than one.
 */
export function stageMoveCommand(ask: MoveAsk): ConfigCommand {
  const mounted = ask.volumes.filter((other) => other.mounts.some((mount) => mount.service === ask.service));
  const command: StageMove = {
    id: crypto.randomUUID(),
    environment: ask.environment,
    service: ask.service,
    to: ask.to,
    name: uniqueName(ask.volume.name, ask.volumes.map((other) => other.name), { tail: "-moved" }),
    max_downtime_secs: ask.maxDowntimeSecs,
    keep_mirror: ask.keepMirror,
  };
  if (mounted.length > 1) command.volume = ask.volume.name;
  return { command: "stage_move", ...command };
}

/**
 * Stage a restore of `volume`'s point taken at `at` into a new Volume on the Server that holds it. A roll back mounts the
 * new Volume where `volume` was; keeping it as new leaves every mount alone. Its data lands only once its Restore step
 * runs, and a Deploy naming it is refused until then.
 */
export function restoreVolumeCommand(ask: {
  readonly environment: EnvironmentRef;
  readonly volume: VolumeListing;
  readonly volumes: readonly VolumeListing[];
  readonly at: number;
  readonly keepAsNew: boolean;
}): ConfigCommand {
  return {
    command: "restore_volume",
    id: crypto.randomUUID(),
    environment: ask.environment,
    volume: ask.volume.name,
    at: ask.at,
    name: uniqueName(ask.volume.name, ask.volumes.map((other) => other.name), { tail: "-restored" }),
    keep_as_new: ask.keepAsNew,
  };
}
