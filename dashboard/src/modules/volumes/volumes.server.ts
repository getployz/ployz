import "@tanstack/react-start/server-only";
import type { BatchCommand, SetVolumeSizeRequest, ConfigCommand, EnvironmentRef, MachineId, PlacedMirror, ServerRef, Signed, SnapshotsAnswer } from "@ployz/sdk";
import { Effect, Option, Schedule, Schema } from "effect";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { callStore, callStoreBy, readStore, storeSystem } from "#/modules/config-store/config-store.server";
import { gigabytes } from "#/modules/config-store/store-volumes";
import { mountPath, volumeNodePath } from "#/modules/config-store/setting-paths";
import type { Actor } from "#/modules/identity/actor";
import { refusalWords } from "#/modules/machines/server-web-traffic.server";
import { type Access, requireAccess } from "#/modules/organization/access.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { dockerVolumeName } from "#/modules/runtime/naming";
import type { PloyzSdkError, PloyzSession } from "#/modules/runtime/ployz.server";
import { readClusterSealing } from "#/modules/sealing/cluster-sealing.server";
import { AppConfig } from "#/server/config.server";
import { NotFound, Validation } from "#/server/public-error";
import type { RestoreTerms } from "./restore";
import { type EnvironmentPlaces, restoreLandsOn, type VolumeSnapshots } from "./volumes";

const verifying = Effect.gen(function* () {
  if (!import.meta.env.DEV || !(yield* AppConfig).verify.runtime) return null;
  const fixture = yield* Effect.promise(() => import("./volumes.verify-fixture"));
  const cluster = (organizationId: string) => readClusterSealing(organizationId).pipe(
    Effect.flatMap((sealing) => sealing.state === "ready" ? Effect.succeed(sealing.publicKey) : Effect.fail(refuse("Couldn't read your cluster."))));
  return { fixture, scenario: fixture.verifyScenario(), cluster };
});

const refuse = (message: string) => new Validation({ message, userFacing: true });

const connected = Effect.fn("Volumes.session")(function* (organizationId: string) {
  const opened = yield* (yield* OrganizationRuntime).open(organizationId, undefined, { shared: true });
  return opened.status === "connected" ? opened.connected : null;
});

const withSession = <A, R>(organizationId: string, work: (session: PloyzSession) => Effect.Effect<A, PloyzSdkError, R>) =>
  Effect.gen(function* () {
    const session = yield* connected(organizationId);
    if (session === null) return yield* refuse(SERVERS_UNANSWERED_MESSAGE);
    return yield* work(session).pipe(Effect.mapError((error) => refuse(refusalWords(error))));
  }).pipe(Effect.scoped);

/** `withSession`, for work that already turned its own failures into refusals. */
const withSessionOrFail = <A, R>(organizationId: string, work: (session: PloyzSession) => Effect.Effect<A, Validation, R>) =>
  Effect.gen(function* () {
    const session = yield* connected(organizationId);
    if (session === null) return yield* refuse(SERVERS_UNANSWERED_MESSAGE);
    return yield* work(session);
  }).pipe(Effect.scoped);

const storeVolumes = Effect.fn("Volumes.store")(function* (organizationId: string, environment: EnvironmentRef) {
  const [{ volumes }, { namespace }] = yield* Effect.all([
    readStore(organizationId, { query: "volumes", environment }),
    readStore(organizationId, { query: "namespace", environment }),
  ], { concurrency: 2 });
  return { namespace, volumes };
});

const managedVolumes = Effect.fn("Volumes.managed")(function* (organizationId: string, environment: EnvironmentRef) {
  const { namespace, volumes } = yield* storeVolumes(organizationId, environment);
  return {
    namespace,
    volumes: volumes
      .filter((volume) => volume.deployed && volume.storage.kind === "provisioned")
      .map((volume) => {
        const from = volume.restore?.moved ? volumes.find((other) => other.name === volume.restore?.from) : undefined;
        return { id: volume.id, name: volume.name, dockerVolume: dockerVolumeName(namespace, volume.id),
          movedFrom: from === undefined ? null : dockerVolumeName(namespace, from.id),
          services: volume.mounts.map((mount) => mount.service) };
      }),
  };
});

const volumeNamed = Effect.fn("Volumes.named")(function* (organizationId: string, environment: EnvironmentRef, volumeId: string) {
  const found = (yield* managedVolumes(organizationId, environment)).volumes.find((volume) => volume.id === volumeId);
  if (found === undefined) return yield* new NotFound({ message: "That volume isn't deployed as a Managed volume.", userFacing: true });
  return found;
});

export const readEnvironmentPlaces = Effect.fn("Volumes.places")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:read");
  const { namespace, volumes } = yield* managedVolumes(organization.id, input.environment);
  const verify = yield* verifying;
  if (verify !== null) {
    return { kind: "read", namespace, places: Object.fromEntries(volumes.map((volume) => [volume.id, verify.fixture.verifyPlaces(verify.scenario)])) } satisfies EnvironmentPlaces;
  }
  if (volumes.length === 0) return { kind: "read", namespace, places: {} } satisfies EnvironmentPlaces;
  const session = yield* connected(organization.id);
  if (session === null) return { kind: "unread", message: SERVERS_UNANSWERED_MESSAGE } satisfies EnvironmentPlaces;
  return yield* session.volumePlaces(volumes.map((volume) => volume.movedFrom === null
    ? { name: volume.name, docker_volume: volume.dockerVolume }
    : { name: volume.name, docker_volume: volume.dockerVolume, moved_from: volume.movedFrom })).pipe(
    Effect.map((places): EnvironmentPlaces => ({
      kind: "read",
      namespace,
      places: Object.fromEntries(volumes.flatMap((volume, index) => places[index] === undefined ? [] : [[volume.id, places[index]]])),
    })),
    Effect.catch((error) => Effect.succeed<EnvironmentPlaces>({ kind: "unread", message: refusalWords(error) })),
  );
}, Effect.scoped);

export const readSnapshots = Effect.fn("Volumes.snapshots")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string; readonly server: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:read");
  const volume = yield* volumeNamed(organization.id, input.environment, input.volumeId);
  const verify = yield* verifying;
  if (verify !== null) return { kind: "read", snapshots: verify.fixture.verifySnapshots(Date.now()) } satisfies VolumeSnapshots;
  const session = yield* connected(organization.id);
  if (session === null) return { kind: "unread", message: SERVERS_UNANSWERED_MESSAGE } satisfies VolumeSnapshots;
  return yield* session.listSnapshots(input.server, volume.dockerVolume).pipe(
    Effect.map((listed): VolumeSnapshots => ({ kind: "read", snapshots: listed.snapshots })),
    Effect.catch((error) => Effect.succeed<VolumeSnapshots>({ kind: "unread", message: refusalWords(error) })),
  );
}, Effect.scoped);

export const addMirror = Effect.fn("Volumes.addMirror")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string; readonly to: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const volume = yield* volumeNamed(organization.id, input.environment, input.volumeId);
  if ((yield* verifying) !== null) return { slot: "verify" };
  return yield* withSession(organization.id, (session) => session.addMirror({ name: volume.name, docker_volume: volume.dockerVolume }, input.to));
});

export const removeMirror = Effect.fn("Volumes.removeMirror")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string; readonly server: string; readonly approval: Signed },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:delete-copy");
  const volume = yield* volumeNamed(organization.id, input.environment, input.volumeId);
  if ((yield* verifying) !== null) return { released: true };
  return yield* withSession(organization.id, (session) =>
    session.removeMirror({ name: volume.name, docker_volume: volume.dockerVolume }, input.server, input.approval));
});

export const takeSnapshot = Effect.fn("Volumes.takeSnapshot")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string; readonly server: string; readonly request: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const volume = yield* volumeNamed(organization.id, input.environment, input.volumeId);
  if ((yield* verifying) !== null) return { snapshot: `manual-${input.request}`, guid: "verify" };
  return yield* withSession(organization.id, (session) => session.snapshotVolume(input.server, volume.dockerVolume, input.request));
});

type SignedRestore = {
  readonly environment: EnvironmentRef;
  readonly server: string;
  readonly seed: { readonly name: string; readonly into: string; readonly guid: string };
  readonly step: Signed;
  readonly backupLandsAs: string | null;
};

const RESTORE_LANDS_WITHIN = "10 seconds";

export const sendRestoreStep = Effect.fn("Volumes.sendRestoreStep")(function* (organizationId: string, restore: SignedRestore) {
  if ((yield* verifying) !== null) return "landed" as const;
  const seeded = yield* withSession(organizationId, (session) =>
    session.volumeSwitch(restore.server, { command: "seed_copy", payload: { seed: restore.seed, step: restore.step } }));
  if (seeded.copy === null && restore.backupLandsAs !== null) return "copying" as const;
  if (seeded.copy === null) return yield* refuse("The Server no longer holds this restore's copy. Discard the restored volume, then restore again.");
  if (seeded.copy.kind !== "root") return "copying" as const;
  if (restore.backupLandsAs !== null && seeded.copy.origin !== restore.backupLandsAs) {
    return yield* refuse("Another volume on that Server already has this name. Discard the restored volume, then restore again.");
  }
  return "landed" as const;
});

export const recordRestore = Effect.fn("Volumes.recordRestore")(function* (organizationId: string, restore: SignedRestore) {
  const command: ConfigCommand = { command: "record_restore", environment: restore.environment, step: restore.step };
  const written = yield* callStore(organizationId, null, { operation: "write", command });
  if (!written.ok) return yield* refuse(written.refusal.message);
});

type ManagedVolume = Effect.Success<ReturnType<typeof volumeNamed>>;

const placesQuery = (volume: ManagedVolume) => volume.movedFrom === null
  ? { name: volume.name, docker_volume: volume.dockerVolume }
  : { name: volume.name, docker_volume: volume.dockerVolume, moved_from: volume.movedFrom };

export const mirrorsOf = Effect.fn("Volumes.mirrorsOf")(function* (organizationId: string, environment: EnvironmentRef) {
  const { volumes } = yield* managedVolumes(organizationId, environment);
  if (volumes.length === 0) return new Map<string, PlacedMirror[]>();
  const places = yield* withSession(organizationId, (session) => session.volumePlaces(volumes.map(placesQuery)));
  return new Map(volumes.map((volume, index) => [volume.id, (places[index]?.mirrors ?? []).map((mirror): PlacedMirror => ({
    server: { machine: mirror.machine, name: mirror.server }, state: mirror.state, newest_at: mirror.newest_unix_seconds,
  }))]));
});

export const mirrorOnto = Effect.fn("Volumes.mirrorOnto")(function* (organizationId: string, environment: EnvironmentRef, volumeId: string, to: ServerRef) {
  const volume = yield* volumeNamed(organizationId, environment, volumeId);
  return yield* withSession(organizationId, (session) => session.addMirror({ name: volume.name, docker_volume: volume.dockerVolume }, to.name));
});

const writerSnapshots = Effect.fn("Volumes.writerSnapshots")(function* (organizationId: string, volume: ManagedVolume) {
  return yield* withSession(organizationId, (session) => Effect.gen(function* () {
    const [place] = yield* session.volumePlaces([placesQuery(volume)]);
    if (place === undefined || place.server === null || place.machine === null) return null;
    const { snapshots } = yield* session.listSnapshots(place.server, volume.dockerVolume);
    return { server: { machine: place.machine, name: place.server }, snapshots };
  }));
});

const NO_WRITER = (name: string) => `No server holds ${name}'s writable copy right now, so its snapshots can't be read.`;

export const snapshotsOf = Effect.fn("Volumes.snapshotsOf")(function* (organizationId: string, environment: EnvironmentRef, name: string) {
  const volume = (yield* managedVolumes(organizationId, environment)).volumes.find((candidate) => candidate.name === name);
  if (volume === undefined) return yield* new NotFound({ message: "That volume isn't deployed as a Managed volume.", userFacing: true });
  const read = yield* writerSnapshots(organizationId, volume);
  if (read === null) return yield* refuse(NO_WRITER(name));
  return {
    server: read.server.name,
    snapshots: read.snapshots.map(({ snapshot, kind, created_unix_seconds, used_bytes }) => ({ snapshot, kind, taken_at: created_unix_seconds, used_bytes })),
  } satisfies SnapshotsAnswer;
});

export const planRollback = Effect.fn("Volumes.planRollback")(function* (organizationId: string, environment: EnvironmentRef, volumeId: string, snapshot: string) {
  const volume = yield* volumeNamed(organizationId, environment, volumeId);
  const read = yield* writerSnapshots(organizationId, volume);
  if (read === null) return yield* refuse(NO_WRITER(volume.name));
  const point = read.snapshots.find((listed) => listed.snapshot === snapshot);
  if (point === undefined) return yield* refuse(`${volume.name} has no snapshot ${snapshot} on ${read.server.name}.`);
  return { volume, server: read.server, point: { guid: point.guid, takenAtSeconds: point.created_unix_seconds } };
});

type RollbackPlan = Effect.Success<ReturnType<typeof planRollback>>;

export const stageRollback = Effect.fn("Volumes.stageRollback")(function* (by: Access, environment: EnvironmentRef, plan: RollbackPlan) {
  const organizationId = by.organization.id;
  let id = (yield* storeVolumes(organizationId, environment)).volumes.find((volume) =>
    volume.restore?.state === "pending" && !volume.restore.moved && volume.restore.from === plan.volume.name && volume.restore.at === plan.point.takenAtSeconds
    && (volume.mounts.length > 0 || plan.volume.services.length === 0))?.id;
  if (id === undefined) {
    id = crypto.randomUUID();
    const command: ConfigCommand = {
      command: "restore_volume", id, environment, volume: plan.volume.name, at: plan.point.takenAtSeconds, keep_as_new: false, machine: plan.server.machine,
    };
    const written = yield* callStoreBy(organizationId, by, { operation: "write", command });
    if (!written.ok) return yield* refuse(written.refusal.message);
  }
  const { namespace, volumes } = yield* storeVolumes(organizationId, environment);
  const restore = volumes.find((volume) => volume.id === id)?.restore;
  if (restore?.state !== "pending" || restore.source === undefined || restore.into === undefined || restore.birth === undefined) {
    return yield* refuse(`${plan.volume.name}'s restore can't be read. Discard the restored volume, then approve again.`);
  }
  if (!restoreLandsOn(restore.birth, plan.server.machine)) {
    return yield* refuse(`${plan.volume.name}'s restore wasn't staged to land on ${plan.server.name}. Discard the restored volume, then approve again.`);
  }
  return {
    namespace, machine: plan.server.machine, source: restore.source, sourceBirth: restore.source_birth ?? null, into: restore.into, birth: restore.birth, point: plan.point,
  } satisfies RestoreTerms;
});

export const unstageRollback = Effect.fn("Volumes.unstageRollback")(function* (by: Access, environment: EnvironmentRef, from: string, into: string) {
  const { namespace, volumes } = yield* storeVolumes(by.organization.id, environment);
  const restored = volumes.find((volume) => dockerVolumeName(namespace, volume.id) === into);
  const source = volumes.find((volume) => volume.id === from);
  if (restored?.restore?.state !== "pending" || source === undefined || restored.restore.from !== source.name) return;
  const commands: BatchCommand[] = [
    { command: "discard", environment, path: volumeNodePath(restored.name), version: null },
    ...restored.mounts
      .filter((mount) => !source.mounts.some((held) => held.service === mount.service))
      .map((mount): BatchCommand => ({ command: "discard", environment, path: mountPath(mount.service, source.name), version: null })),
  ];
  yield* callStoreBy(by.organization.id, by, { operation: "write", command: { command: "batch", environment, commands } });
});

const CopyInto = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Struct({ into: Schema.String })));
const CopyBackup = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Struct({
  origin: Schema.String,
  backup: Schema.Struct({ manifest: Schema.String }),
})));

/**
 * Land the restore `copy` signs on its Server and record it; answers the new Volume's name. Run again once landed, it
 * only answers. A copy still running dies, so whoever runs the approved step tries it again.
 */
export const landRollback = Effect.fn("Volumes.landRollback")(function* (organizationId: string, environment: EnvironmentRef, plan: RollbackPlan, copy: Signed) {
  const { namespace, volumes } = yield* storeVolumes(organizationId, environment);
  const into = Option.getOrUndefined(CopyInto(copy.body))?.into;
  const restored = volumes.find((volume) => dockerVolumeName(namespace, volume.id) === into);
  const restore = restored?.restore;
  if (restored === undefined || restore === undefined || restore.moved || restore.from !== plan.volume.name || restore.at !== plan.point.takenAtSeconds) {
    return yield* refuse("That rollback's restore was discarded. Ask again.");
  }
  if (restore.state === "ready") return restored.name;
  if (restore.source === undefined || restore.into === undefined) return yield* refuse("That rollback's restore can't be read. Discard the restored volume, then ask again.");
  const signed: SignedRestore = { environment, server: plan.server.machine, seed: { name: restore.source, into: restore.into, guid: plan.point.guid }, step: copy, backupLandsAs: null };
  const landed = yield* sendRestoreStep(organizationId, signed).pipe(
    Effect.repeat({ schedule: Schedule.spaced("1 second"), while: (state) => state === "copying" }),
    Effect.timeoutOption(RESTORE_LANDS_WITHIN),
  );
  if (Option.isNone(landed)) return yield* Effect.die(new Error(`${plan.server.name} is still restoring ${plan.volume.name}`));
  yield* recordRestore(organizationId, signed);
  return restored.name;
});

export const runRestore = Effect.fn("Volumes.runRestore")(function* (
  actor: Actor,
  input: {
    readonly organizationSlug: string;
    readonly environment: EnvironmentRef;
    readonly volumeId: string;
    readonly server: MachineId;
    readonly guid: string;
    readonly approval: Signed;
  },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const { namespace, volumes } = yield* storeVolumes(organization.id, input.environment);
  const restored = volumes.find((volume) => volume.id === input.volumeId);
  const done = restored?.restore?.state === "ready" && !restored.restore.moved ? restored.restore : null;
  const replays = done?.into !== undefined && done.into === Option.getOrUndefined(CopyInto(input.approval.body))?.into && restored?.origin !== undefined;
  if (replays && done?.backup !== undefined && done.source !== undefined && done.into !== undefined && restored?.origin !== undefined) {
    const signed = Option.getOrUndefined(CopyBackup(input.approval.body));
    if (signed?.backup.manifest !== done.backup.manifest || signed.origin !== done.backup.origin) {
      return yield* refuse("That approval restores another backup. Discard the restored volume, then restore again.");
    }
    const replay: SignedRestore = {
      environment: input.environment, server: input.server, seed: { name: done.source, into: done.into, guid: input.guid }, step: input.approval, backupLandsAs: restored.origin,
    };
    if ((yield* sendRestoreStep(organization.id, replay)) === "landed") return { copy: "landed" as const };
    return yield* refuse("That restore isn't on that Server. Discard the restored volume, then restore again.");
  }
  if (replays && done?.into !== undefined && restored?.origin !== undefined) {
    const name = done.into;
    const held = yield* withSession(organization.id, (session) =>
      session.volumeSwitch(input.server, { command: "inspect_volume_copy", payload: { name } }));
    if (held.copy?.kind === "root" && held.copy.origin === restored.origin) return { copy: "landed" as const };
  }
  const pending = restored?.restore?.state === "pending" && !restored.restore.moved ? restored.restore : null;
  const from = volumes.find((volume) => volume.name === pending?.from);
  const source = pending?.source ?? (from === undefined ? undefined : dockerVolumeName(namespace, from.id));
  const into = pending?.into ?? (restored === undefined ? undefined : dockerVolumeName(namespace, restored.id));
  if (pending === null || source === undefined || into === undefined) return yield* refuse("That volume has no restore waiting.");
  const backupLandsAs = pending.backup === undefined ? null : restored?.origin ?? null;
  if (pending.backup !== undefined && backupLandsAs === null) return yield* refuse("That restore can't be read. Discard the restored volume, then restore again.");
  const seed = { name: source, into, guid: input.guid };
  const restore: SignedRestore = { environment: input.environment, server: input.server, seed, step: input.approval, backupLandsAs };
  const landed = yield* sendRestoreStep(organization.id, restore).pipe(
    Effect.repeat({ schedule: Schedule.spaced("1 second"), while: (copy) => copy === "copying" }),
    Effect.timeoutOption(RESTORE_LANDS_WITHIN),
  );
  if (Option.isNone(landed)) return { copy: "copying" as const };
  yield* recordRestore(organization.id, restore);
  return { copy: "landed" as const };
});

const SizeRefused = Schema.decodeUnknownOption(Schema.Struct({
  details: Schema.Struct({ reason: Schema.String, floor_bytes: Schema.optional(Schema.Number) }),
}));

/** The writer's refusal of a size in the dashboard's words, or the SDK's when it carries no refusal. */
function sizeRefusal(volume: string, server: string, to: number, error: PloyzSdkError) {
  const refused = SizeRefused("cause" in error ? error.cause : undefined);
  if (Option.isNone(refused)) return refusalWords(error);
  const { reason, floor_bytes: floor } = refused.value.details;
  switch (reason) {
    case "below_floor": return `${server} can't shrink ${volume} to ${gigabytes(to)} GB${floor === undefined ? "" : `; its data needs at least ${Math.ceil(floor / 1e9)} GB`}.`;
    case "no_capacity": return `${server} has no room to grow ${volume} to ${gigabytes(to)} GB.`;
    case "switching": return `${server} is busy with ${volume}. Try again in a moment.`;
    default: return refusalWords(error);
  }
}

/**
 * Set a deployed Managed Volume's size on the Server that writes it, and record it in the Store. The record is Cloud's
 * own system event, which only matches the size the Store holds now. A shrink records first and takes the record back
 * if the Server refuses, so the Store never names a size above what the copy holds; a grow records after.
 */
export const resizeVolume = Effect.fn("Volumes.resize")(function* (
  organizationId: string, environment: EnvironmentRef, volumeId: string, to: number,
) {
  const { environment: { id: environmentId }, volumes } = yield* readStore(organizationId, { query: "volumes", environment });
  const found = volumes.find((volume) => volume.id === volumeId);
  if (found === undefined || !found.deployed) return yield* new NotFound({ message: "That volume isn't deployed.", userFacing: true });
  if (found.storage.kind !== "provisioned" || found.recorded_storage === undefined) {
    return yield* refuse(`${found.name} uses Docker storage, which has no size to change.`);
  }
  const from = found.recorded_storage;
  if ((yield* verifying) !== null) return { bound_bytes: to };
  const volume = yield* volumeNamed(organizationId, environment, volumeId);
  const record = (before: number, after: number) =>
    storeSystem(organizationId, { event: "volume_resized", environment: environmentId, volume: volumeId, from: before, to: after }).pipe(
      Effect.catchTag("StoreRefused", (refused) => Effect.fail(refuse(refused.refusal.message))));
  const shrink = to < from;
  if (shrink) yield* record(from, to);
  const held = yield* withSessionOrFail(organizationId, (session) => Effect.gen(function* () {
    const [place] = yield* session.volumePlaces([placesQuery(volume)]).pipe(Effect.mapError((error) => refuse(refusalWords(error))));
    if (place === undefined || place.server === null || place.machine === null) return yield* refuse(`No server holds ${volume.name}'s writable copy right now.`);
    const server = place.server;
    const payload: SetVolumeSizeRequest = { name: volume.dockerVolume, maximum_bytes: to };
    if (to <= from) payload.allow_shrink = true;
    return yield* session.volumeSwitch(place.machine, { command: "set_volume_size", payload }).pipe(
      Effect.mapError((error) => refuse(sizeRefusal(volume.name, server, to, error))));
  })).pipe(Effect.tapError(() => shrink ? record(to, from).pipe(Effect.ignore) : Effect.void));
  if (!shrink && to !== from) yield* record(from, to);
  return held;
});
