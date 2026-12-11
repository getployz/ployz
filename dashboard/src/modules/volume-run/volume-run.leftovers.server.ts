import "@tanstack/react-start/server-only";
import type { MachineId, SlotId, Snapshot } from "@ployz/sdk";
import { Effect } from "effect";
import { parseDockerVolumeName } from "#/modules/runtime/naming";
import { confirmedCopy, leftoverRm, mayHoldOnlyWrites } from "#/modules/volume-run/plan";
import type { ConfirmedCopy, Member, VolumeRunView } from "#/modules/volume-run/volume-run";
import { observeVolumeMembers } from "#/modules/volume-run/volume-run.cluster.server";
import { configVolumeNames, type CopyObserver, type NameInspector, observeOrganizationCopies, orphanSlotNames, unheldRootNames } from "#/modules/volume-run/volume-run.orphans.server";
import { insertLeftoverDelete } from "#/modules/volume-run/volume-run.rows.server";
import { SERVERS_UNANSWERED_MESSAGE, type StoreRefusal } from "#/lib/refusal";
import type { Actor } from "#/modules/identity/actor";
import { refusalWords } from "#/modules/machines/server-web-traffic.server";
import type { OperationAsked } from "#/modules/operations/asked";
import type { Gate } from "#/modules/operations/gate.server";
import { requireAccess } from "#/modules/organization/access.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { Conflict, Validation } from "#/server/public-error";

/**
 * A copy a deleted Volume left on a Server that the orphan sweep keeps, because its Server may hold writes no other
 * Server has or can't say. Only a person deletes one, after seeing it.
 */
export type LeftoverCopy = {
  readonly docker_volume: string;
  readonly server: string;
  readonly machine_id: MachineId;
  readonly slot: SlotId;
  readonly newest: Snapshot;
  /** Null when the Server's Ployz doesn't say. */
  readonly written_here: boolean | null;
  /** The most the copy holds, when the Server reports it. */
  readonly bound_bytes: number | null;
  /** What a delete names, so it deletes this copy as shown, and nothing replaced or written there since. */
  readonly confirm: string;
};

const WRITTEN = { true: "written", false: "copied", null: "unknown" } as const;

function leftover(dockerVolume: string, member: Member): LeftoverCopy | null {
  if (!member.answered || !mayHoldOnlyWrites(member) || member.view.copy?.kind !== "slot" || member.view.copy.newest === null) return null;
  const copy = confirmedCopy(member);
  if (copy === null) return null;
  return {
    docker_volume: dockerVolume,
    server: member.machine.name,
    machine_id: member.machine.id,
    slot: copy.slot,
    newest: member.view.copy.newest,
    written_here: copy.written_here,
    bound_bytes: member.boundBytes ?? null,
    confirm: `${copy.slot}-${copy.newest}-${WRITTEN[`${copy.written_here}`]}`,
  };
}

/** Every copy of a deleted Volume the orphan sweep keeps, by Docker Volume and Server. */
export const listLeftovers = Effect.fn("VolumeRun.listLeftovers")(function* (
  organizationId: string,
  observe: CopyObserver = observeOrganizationCopies,
  inspect: NameInspector = observeVolumeMembers,
) {
  const copies = yield* observe(organizationId);
  if (copies.length === 0) return [];
  const names = orphanSlotNames(copies, yield* configVolumeNames(organizationId));
  const found = yield* Effect.forEach(names, (name) => inspect(organizationId, name).pipe(
    Effect.map((members) => members.flatMap((member) => leftover(name, member) ?? [])),
    Effect.catch((error) => Effect.logWarning("Leftover inspect failed.", { organizationId, name, error }).pipe(Effect.as([]))),
  ), { concurrency: 4 });
  return found.flat();
});

const gb = (bytes: number) => `${Math.round(bytes / 1e8) / 10} GB`;

/** The copy as a person confirms it: where it is, its newest snapshot, its size and whether it may hold unique writes. */
export function describeLeftover(copy: LeftoverCopy) {
  const when = new Date(copy.newest.created_unix_seconds * 1000).toISOString().slice(0, 16).replace("T", " ");
  const size = copy.bound_bytes === null ? "" : `, up to ${gb(copy.bound_bytes)}`;
  const writes = copy.written_here === true ? "may hold writes no other Server has"
    : copy.written_here === false ? "holds writes copied from another Server" : "unknown whether it holds writes no other Server has";
  return `${copy.docker_volume} on ${copy.server}: slot ${copy.slot}, last snapshot ${copy.newest.name} (${when} UTC)${size}; ${writes}`;
}

type Deleted = { readonly ok: true; readonly run: VolumeRunView } | { readonly ok: false; readonly refusal: StoreRefusal };

const refused = (code: StoreRefusal["code"], message: string, details: StoreRefusal["details"] = null): Deleted =>
  ({ ok: false, refusal: { code, message, details } });

/** A leftover's delete as a person says yes to it, bound to the copy its Server reports now. */
const askedDelete = (copy: LeftoverCopy, confirms: ConfirmedCopy): OperationAsked => {
  const named = `${copy.docker_volume} on ${copy.server}`;
  const node = `${copy.machine_id}/${copy.docker_volume}`;
  return {
    subject: `leftover:${node}`,
    action: "volume.remove_mirror",
    verb: "remove_mirror",
    name: named,
    preview: { docker_volume: copy.docker_volume, server: copy.server, confirms: [confirms] },
    effects: [{ kind: "deletes_volume", name: named, node, path: `volumes/${node}` }],
    ployz: `${leftoverRm(copy.docker_volume, copy.server)} --confirm ${copy.confirm}`,
  };
};

/**
 * Deletes the copy `dockerVolume` left on `server`, once `confirm` names it as its Server reports it now and `gate`
 * lets the caller delete it. Without it, or once the copy changed, nothing is deleted and the refusal shows the copy and
 * the command that deletes it.
 */
export const deleteLeftover = Effect.fn("VolumeRun.deleteLeftover")(function* (
  caller: { readonly userId: string | null; readonly organizationId: string },
  input: { readonly dockerVolume: string; readonly server: string; readonly confirm: string | null },
  gate: Gate,
  inspect: NameInspector = observeVolumeMembers,
) {
  const { organizationId } = caller;
  const { dockerVolume, server } = input;
  const parsed = parseDockerVolumeName(dockerVolume);
  if (parsed === null) return refused("not_found", `Expected a Docker Volume name, as ployz volume leftovers lists it`);
  if ((yield* configVolumeNames(organizationId)).has(dockerVolume)) {
    return refused("invalid", `${dockerVolume} belongs to a Volume that still exists. Delete its copies with ployz volume mirror rm`);
  }
  const members = yield* inspect(organizationId, dockerVolume);
  const member = members.find((each) => each.machine.name === server);
  const found = member === undefined ? null : leftover(dockerVolume, member);
  if (member === undefined || found === null) {
    return refused("not_found", `${server} keeps no copy of ${dockerVolume}. ployz volume leftovers lists the kept copies`);
  }
  if (input.confirm !== found.confirm) {
    const next = `${leftoverRm(dockerVolume, server)} --confirm ${found.confirm}`;
    const changed = input.confirm === null ? "" : "It changed since you looked. ";
    return refused("confirmation_required", `${changed}${describeLeftover(found)}. Run ${next} to delete it`, { next, copy: found });
  }
  // An older Ployz deletes a slot without asking whether it holds writes no other Server has, so it gets no delete.
  if (member.answered && member.keepsWritten !== true) {
    return refused("unsupported", `Upgrade ${server} first. Its Ployz would delete ${dockerVolume}'s copy even if it holds writes no other Server has, so nothing was changed`);
  }
  const copy: ConfirmedCopy = { machine: found.machine_id, slot: found.slot, newest: found.newest.guid, written_here: found.written_here };
  const allowed = yield* gate(askedDelete(found, copy));
  if (!allowed.ok) return { ok: false, refusal: allowed.refusal } satisfies Deleted;
  const machine = { id: found.machine_id, name: server };
  const confirmed = { by: "person" as const, copies: [copy] };
  const run = yield* insertLeftoverDelete({ ...caller, confirmed }, { environmentId: parsed.namespace, volumeId: parsed.volumeId, dockerVolume }, machine);
  if (run === null) return refused("conflict", `A run on ${dockerVolume} is under way. Try again once it ends`);
  return { ok: true, run } satisfies Deleted;
});

/** A stranded root volume on a Server whose namespace no longer exists in the Config Store. */
export type OrphanRootVolume = {
  readonly docker_volume: string;
  readonly server: string;
  readonly machine_id: MachineId;
  readonly bound_bytes: number | null;
};

export type ServerLeftovers = {
  readonly slots: readonly LeftoverCopy[];
  readonly roots: readonly OrphanRootVolume[];
};

function orphanRoot(dockerVolume: string, member: Member): OrphanRootVolume | null {
  if (!member.answered || member.view.copy?.kind !== "root" || member.view.copy.seed) return null;
  return {
    docker_volume: dockerVolume,
    server: member.machine.name,
    machine_id: member.machine.id,
    bound_bytes: member.boundBytes ?? null,
  };
}

/** The copies and stranded roots deleted Volumes left on one Server, for its page. */
export const listServerLeftovers = Effect.fn("VolumeRun.listServerLeftovers")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly machineId: MachineId },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
  const found = yield* Effect.gen(function* () {
    const copies = yield* observeOrganizationCopies(organization.id);
    if (copies.length === 0) return { slots: [], roots: [] } satisfies ServerLeftovers;
    const config = yield* configVolumeNames(organization.id);
    const slotNames = orphanSlotNames(copies, config);
    const rootNames = unheldRootNames(copies, config);
    const [slotGroups, rootGroups] = yield* Effect.all([
      Effect.forEach(slotNames, (name) => observeVolumeMembers(organization.id, name).pipe(
        Effect.map((members) => members.flatMap((member) => leftover(name, member) ?? [])),
        Effect.catch((error) => Effect.logWarning("Leftover inspect failed.", { organizationId: organization.id, name, error }).pipe(Effect.as([]))),
      ), { concurrency: 4 }),
      Effect.forEach(rootNames, (name) => observeVolumeMembers(organization.id, name).pipe(
        Effect.map((members) => members.flatMap((member) => orphanRoot(name, member) ?? [])),
        Effect.catch((error) => Effect.logWarning("Orphan root inspect failed.", { organizationId: organization.id, name, error }).pipe(Effect.as([]))),
      ), { concurrency: 4 }),
    ]);
    return {
      slots: slotGroups.flat().filter((copy) => copy.machine_id === input.machineId),
      roots: rootGroups.flat().filter((root) => root.machine_id === input.machineId),
    } satisfies ServerLeftovers;
  }).pipe(
    Effect.catch((error) => Effect.logWarning("Leftover list failed.", { organizationId: organization.id, error }).pipe(Effect.as({ slots: [], roots: [] } satisfies ServerLeftovers))),
  );
  return found;
});

/** Move an unowned root volume on a Server into Server Trash so it can be restored into an environment or deleted. */
export const trashOrphanRoot = Effect.fn("VolumeRun.trashOrphanRoot")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly machineId: MachineId; readonly dockerVolume: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  if (parseDockerVolumeName(input.dockerVolume) === null) {
    return yield* new Validation({ message: "Expected a Docker volume name.", userFacing: true });
  }
  if ((yield* configVolumeNames(organization.id)).has(input.dockerVolume)) {
    return yield* new Conflict({ message: `${input.dockerVolume} belongs to a volume in an environment.`, userFacing: true });
  }
  const members = yield* observeVolumeMembers(organization.id, input.dockerVolume).pipe(
    Effect.mapError(() => new Validation({ message: SERVERS_UNANSWERED_MESSAGE, userFacing: true })),
  );
  const member = members.find((each) => each.machine.id === input.machineId);
  if (member === undefined || orphanRoot(input.dockerVolume, member) === null) {
    return yield* new Conflict({
      message: `${input.dockerVolume} is no longer an unowned root volume on this server.`,
      userFacing: true,
    });
  }
  const opened = yield* (yield* OrganizationRuntime).open(organization.id);
  if (opened.status !== "connected") {
    return yield* new Validation({ message: SERVERS_UNANSWERED_MESSAGE, userFacing: true });
  }
  const removals = yield* opened.connected.removeVolumes({
    volumes: [{ machine_id: input.machineId, name: input.dockerVolume }],
    force: false,
  }).pipe(Effect.mapError((error) => new Validation({ message: refusalWords(error), userFacing: true })));
  const failed = removals.find((removal) => removal.outcome.status === "failed");
  if (failed !== undefined && failed.outcome.status === "failed") {
    return yield* new Validation({ message: failed.outcome.error.message, userFacing: true });
  }
  return { docker_volume: input.dockerVolume };
}, Effect.scoped);
