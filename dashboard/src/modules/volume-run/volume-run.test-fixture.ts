import type { MachineId, VolumeCopy, VolumeCopyView } from "@ployz/sdk";
import { Effect } from "effect";
import { asTestDouble } from "#/lib/test-double";
import { requirements } from "#/modules/runtime/daemon-compat";
import type { ConnectedRuntimeClient, OrganizationRuntimeService } from "#/modules/runtime/organization-runtime.server";
import { VolumeCluster } from "#/modules/volume-run/volume-run.cluster.server";
import type { Member, VolumeRunView } from "#/modules/volume-run/volume-run";
import { withRows } from "#/test/organization-runtime";

const snapshot = { name: "w-1-4", guid: "11", created_unix_seconds: 1_790_000_000 };
const older = { ...snapshot, name: "w-1-3", guid: "10" };

/** Each copy a Machine can answer with. */
/** What a Server with a healthy Pool and no pinned Trash adds to every copy it shows. */
export const PROVEN: Required<Pick<VolumeCopyView, "read" | "pinned">> = { read: { kind: "pool", name: "ployz", health: "ONLINE", by: "file" }, pinned: [] };

export const COPIES = {
  writer: { kind: "root", readonly: false, newest: snapshot, epoch: 1, seed: false },
  cut: { kind: "root", readonly: true, newest: snapshot, epoch: 1, seed: false },
  seed: { kind: "root", readonly: false, newest: null, epoch: 0, seed: true },
  rootWithoutSeed: { kind: "root", readonly: false, newest: null, epoch: 0 } as VolumeCopy,
  mirror: { kind: "slot", slot: "1", readonly: true, newest: snapshot, resume_token: null, pull: null, role: "mirror" },
  final: { kind: "slot", slot: "1", readonly: true, newest: { ...snapshot, name: "f-1" }, resume_token: null, pull: null, role: "mirror" },
  old: { kind: "slot", slot: "1", readonly: true, newest: { ...snapshot, name: "f-1" }, resume_token: null, pull: null, role: "old_copy" },
  writtenHere: { kind: "slot", slot: "1", readonly: true, newest: snapshot, resume_token: null, pull: null, role: "mirror", written_here: true },
  behind: { kind: "slot", slot: "1", readonly: true, newest: older, resume_token: null, pull: null, role: "mirror" },
  pulling: { kind: "slot", slot: "1", readonly: true, newest: older, resume_token: null, pull: { target: snapshot.name, failure: null }, role: "mirror" },
  failed: { kind: "slot", slot: "1", readonly: true, newest: older, resume_token: null, pull: { target: snapshot.name, failure: "no space" }, role: "mirror" },
} satisfies Record<string, VolumeCopy>;

/** `unanswered` is a silent Server; `lastWriter` is one whose last report in the Runtime Watch held the primary. */
export type Copy = keyof typeof COPIES | "empty" | "unanswered" | "lastWriter";

/**
 * One Machine's answer for the Volume, named by its Server. `epoch` numbers a root's run of writes. `id` prefixes the
 * Machine id in place of the name, `slot` names a slot copy's slot, and `bound` is the copy's bound in the frame.
 */
export function member(server: string, copy: Copy, options: { epoch?: number; id?: string; slot?: string; bound?: number } = {}): Member {
  const machine = { id: (options.id ?? server).padEnd(32, "0") as MachineId, name: server };
  if (copy === "unanswered") return { machine, answered: false };
  if (copy === "lastWriter") return { machine, answered: false, lastRoot: true };
  const answer: VolumeCopy | null = copy === "empty" ? null : COPIES[copy];
  const view = {
    copy: answer?.kind === "root" && options.epoch !== undefined ? { ...answer, epoch: options.epoch }
      : answer?.kind === "slot" && options.slot !== undefined ? { ...answer, slot: options.slot }
      : answer,
    ...PROVEN,
  };
  const answered: Member = { machine, address: "fdcc::1", answered: true, view, keepsWritten: true };
  return options.bound === undefined ? answered : { ...answered, boundBytes: options.bound };
}

/** `unheard` as a Server whose last report in the Runtime Watch held the primary. */
export const claiming = (unheard: Member): Member => (unheard.answered ? unheard : { ...unheard, lastRoot: true });

export const run = (kind: VolumeRunView["kind"], args: VolumeRunView["args"], state: VolumeRunView["state"]): VolumeRunView => ({
  id: `${kind}-${state}`, volume_id: "v1", volume_name: "data", kind, args, orphan: false, state, epoch: 1, message: null,
  created_at: "2026-10-09T00:00:00.000Z", updated_at: "2026-10-09T00:00:00.000Z", finished_at: null,
});

/** The Volume verbs a Server's daemon serves: the placement set, the check of where a copy's data began, and the keep of a slot written here. */
export const PLACEMENT_VERBS = [requirements.volumeMove.capability, requirements.volumeOrigin.capability, requirements.volumeKeepWritten.capability];

type OtherServer = { readonly name: string; readonly capabilities: readonly string[]; readonly storage?: "stateless" | "pool" };

/**
 * A Cluster whose first report lists the Servers `names`, each with storage and every placement verb, then `others` as
 * they say; `null` is a Cluster never paired.
 */
export const clusterShowing = (names: readonly string[] | null, others: readonly OtherServer[] = []) => {
  const frame = names === null ? null : {
    machines: [...names.map((name): OtherServer => ({ name, capabilities: PLACEMENT_VERBS })), ...others].map((server) => ({
      machine: { id: server.name.padEnd(32, "0"), name: server.name, runtime: { capabilities: server.capabilities } },
      storage: { state: server.storage ?? "pool" },
      heard: "answered",
    })),
    volumes: [],
    incomplete: [],
  };
  return asTestDouble<OrganizationRuntimeService>()(withRows({
    cancel: () => Effect.void,
    open: () => Effect.succeed(frame === null
      ? { status: "no_connection" as const }
      : { status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({ runtimeRows: () => Effect.succeed(frame) }) }),
  }));
};

/** Replaces what the Servers answer a Volume's runs and syncs. Whatever `answers` leaves out still asks the Cluster. */
export const answeringWith = (answers: Partial<typeof VolumeCluster.Service>) =>
  Effect.updateService(VolumeCluster, (cluster) => ({ ...cluster, ...answers }));
