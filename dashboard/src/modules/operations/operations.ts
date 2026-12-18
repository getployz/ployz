import type { Permission } from "#/modules/organization/permissions";
import type { VolumeRunRequestKind } from "#/modules/volume-run/volume-run-states";

export const REQUEST_SCOPES = [
  "server_drain",
  "server_set",
  "server_upgrade",
  "server_clean",
  "server_remove",
  "server_forget",
  "volume_mirror",
  "volume_move",
  "volume_release",
  "volume_mirror_remove",
  "volume_restore",
  "volume_seed",
  "volume_resize",
  "service_restart",
  "service_start",
  "service_stop",
  "service_move",
] as const;
export type RequestScope = (typeof REQUEST_SCOPES)[number];

type Idempotency = RequestScope | { readonly none: string };

/** What the Caller must hold on every surface, and the scope its request key is held under. */
const operation = <const I extends Idempotency>(requires: Permission, idempotency: I) => ({ requires, idempotency });

/** Every Cloud operation the gate and the key table know. Its CLI, agent and dashboard carriage is in `operations.parity.ts`. */
export const OPERATIONS = {
  "server.remove": operation("servers:remove", "server_remove"),
  "server.forget": operation("servers:remove", "server_forget"),
  "server.drain": operation("servers:operate", "server_drain"),
  "server.upgrade": operation("servers:operate", "server_upgrade"),
  "server.set": operation("servers:operate", "server_set"),
  "namespace.clean": operation("servers:operate", "server_clean"),
  "volume.mirror": operation("services:control", "volume_mirror"),
  "volume.sync": operation("services:control", "volume_mirror"),
  "volume.move": operation("services:control", "volume_move"),
  "volume.release": operation("services:control", "volume_release"),
  "volume.remove_mirror": operation("volumes:delete-copy", "volume_mirror_remove"),
  "volume.restore": operation("services:control", "volume_restore"),
  "volume.resize": operation("services:control", "volume_resize"),
  "volume.seed": operation("changes:stage", "volume_seed"),
  "volume.rollback": operation("servers:operate", { none: "A resend carries the same signed copy step, which the Machine takes once per proposal step and only finishes; a landed one answers its Volume." }),
  "volume.backup": operation("changes:deploy", { none: "A second call while one runs is told it is already backing up; a later one takes another backup that pruning drops on schedule." }),
  "service.restart": operation("services:control", "service_restart"),
  "service.start": operation("services:control", "service_start"),
  "service.stop": operation("services:control", "service_stop"),
  "service.move": operation("services:control", "service_move"),
  "cluster.rename": operation("servers:operate", { none: "Saving a name again sets the same name." }),
  "ingress.use": operation("servers:operate", { none: "A switch to where the Cluster already is is refused and changes nothing." }),
  "private_access.use": operation("servers:operate", { none: "Turning it on or off again leaves every Server's router as it is." }),
  "servers.forget_all": operation("servers:remove", { none: "It retries every Server and forgets only when none answers, so a second call finds nothing." }),
} as const;


export const VOLUME_ACTIONS = {
  mirror: "volume.mirror",
  sync: "volume.sync",
  move: "volume.move",
  release: "volume.release",
  delete_mirror: "volume.remove_mirror",
  restore: "volume.restore",
  seed: "volume.seed",
  resize: "volume.resize",
} as const satisfies Record<VolumeRunRequestKind, keyof typeof OPERATIONS>;

/** The operation each Volume Run kind a caller requests is. */
export const VOLUME_OPERATIONS = {
  mirror: OPERATIONS["volume.mirror"],
  sync: OPERATIONS["volume.sync"],
  move: OPERATIONS["volume.move"],
  release: OPERATIONS["volume.release"],
  delete_mirror: OPERATIONS["volume.remove_mirror"],
  restore: OPERATIONS["volume.restore"],
  seed: OPERATIONS["volume.seed"],
  resize: OPERATIONS["volume.resize"],
} as const satisfies Record<VolumeRunRequestKind, { readonly idempotency: RequestScope; readonly requires: Permission }>;
