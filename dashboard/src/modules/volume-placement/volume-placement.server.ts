import "@tanstack/react-start/server-only";
import { randomUUID } from "node:crypto";
import type { BatchCommand, ConfigCommand, ConfigCommitted, EnvironmentRef, MachineId } from "@ployz/sdk";
import { and, eq, inArray, isNotNull, isNull, or, sql } from "drizzle-orm";
import { Data, Effect, Option, Semaphore } from "effect";
import { callStore, readStore } from "#/modules/config-store/config-store.server";
import { refusedWith } from "#/modules/config-store/store-sdk.server";
import { type StoreCall } from "#/modules/config-store/store.contract";
import { serversUnanswered, type StoreRefusal, StoreRefused } from "#/lib/refusal";
import { uniqueName } from "#/modules/config-store/store-services";
import { mountChange } from "#/modules/config-store/store-volumes";
import type { Access } from "#/modules/organization/access.server";
import { ClusterOutOfTime, withClusterBudget } from "#/modules/runtime/organization-runtime.server";
import { failedRestore, volumePlacement } from "#/modules/volume-placement/tables";
import { UNANSWERED, unlessOriginRefused, unlessPlacementRefused } from "#/modules/volume-placement/volume-placement.gates.server";
import { lossByVolume, oldCopies, observePlacement, placementChanges, serversAnswer, placementLosses, type Placement, type PlacementRow, type Seed, type ShownCopy } from "#/modules/volume-placement/volume-placement";
import { lossVersion, storeVersion } from "#/modules/volume-placement/volume-placement.review";
import { lossTime } from "#/utils/relative-time";
import { ACTIVE_VOLUME_RUN_STATES, type ConfirmedCopy, type VolumeRunInput } from "#/modules/volume-run/volume-run";
import { dockerVolumeName, parseDockerVolumeName } from "#/modules/runtime/naming";
import { volumeRun } from "#/modules/volume-run/tables";
import { admitRun, type Caller, ClusterNotConnected, heldStorage, nameRefusal, resolveVolume, storeRefusal, unreachable } from "#/modules/volume-run/volume-run.rows.server";
import { planVolumeRun, VolumeCluster } from "#/modules/volume-run/volume-run.cluster.server";
import { planSeed } from "#/modules/volume-run/plan";
import { type Held, whileLocked } from "#/server/advisory-lock.server";
import { Database } from "#/server/database.server";
import { mountPath, volumeNodePath } from "#/modules/config-store/setting-paths";

type Row = typeof volumePlacement.$inferSelect;

/** One Store call in `organizationId` by the user `by` admits, with what they hold, or by Cloud itself (null). */
export const callStoreBy = <C extends StoreCall>(organizationId: string, by: Access | null, call: C) => by === null
  ? callStore(organizationId, null, call)
  : callStore(organizationId, by.userId, call, { approval: "not_required", permissions: by.permissions, environment: by.environment });

export type PlacementWrite = { readonly ok: true; readonly placement: PlacementRow } | { readonly ok: false; readonly refusal: StoreRefusal };
type PlacementDiscard = { readonly ok: true; readonly placement: PlacementRow | null } | { readonly ok: false; readonly refusal: StoreRefusal };

export const view = (row: Row): PlacementRow => {
  const { volumeId, environmentId, mirrors, deploymentId } = row;
  if (row.staged === null) return { volumeId, environmentId, mirrors, staged: null, unreached: false, deploymentId };
  const { unreached = false, ...staged } = row.staged;
  return { volumeId, environmentId, mirrors, staged, unreached, deploymentId };
};

export const DEPLOYING: StoreRefusal = { code: "conflict", message: "A Deploy is moving this Volume. Wait for it to finish.", details: null };
const UNCHECKED: StoreRefusal = { code: "unavailable", message: "Couldn't check the Deploy that took this Volume. Try again.", details: null };
const RESTORING: StoreRefusal = { code: "conflict", message: "This Volume is a staged restore. Deploy or discard it first.", details: null };
const ELSEWHERE: StoreRefusal = { code: "conflict", message: "This restore belongs to another Environment.", details: null };
const READ: StoreRefusal = { code: "conflict", message: "A restore reads this copy.", details: null };
const DELETING: StoreRefusal = { code: "conflict", message: "This copy is being deleted.", details: null };
const STARTING: StoreRefusal = { code: "conflict", message: "A Deploy or restore is starting. Try again.", details: null };
const NO_ANSWER = serversUnanswered("unavailable");
const NOT_CONNECTED: StoreRefusal = { code: "unavailable", message: "Cloud has no connection to your servers. Try again once one is connected.", details: null };

/**
 * Held shared by each Deploy's admission, and exclusive by a restore being staged or discarded in the Environment: neither
 * sees the other half done, and one admission stalled in its Store write never holds up another. The exclusive side only
 * tries, so a restore or Discard refuses at once rather than queue ahead of the next admission.
 */
const environmentLock = (environmentId: string) => sql`hashtext(${`volume-environment:${environmentId}`})`;

const tryExclusive = Effect.fn("VolumePlacement.tryExclusive")(function* (environmentId: string) {
  const [row] = yield* (yield* Database).drizzle.execute<{ held: boolean }>(
    sql`select pg_try_advisory_xact_lock(${environmentLock(environmentId)}) as held`, "objects");
  return row?.held === true;
});

/** One holder at a time: each keeps a pooled connection while its `body` takes more. */
const stagingHolders = Semaphore.makeUnsafe(1);

/** Runs `body` while Environment `environmentId`'s lock is held exclusively; none when it is taken. */
const whileStaging = <A, E, R>(environmentId: string, body: (held: Held) => Effect.Effect<A, E, R>) =>
  whileLocked(stagingHolders, tryExclusive(environmentId), body);

/**
 * Whether no stageRestore holds Environment `environmentId`: each restore's Store write has then landed or never will, so
 * a missing Volume means its restore is gone. Ask before reading the Store, or a write that lands in between reads as
 * missing. The lock is let go in the same statement, so a transaction asking keeps no restore waiting.
 */
export const restoreSettled = Effect.fn("VolumePlacement.restoreSettled")(function* (environmentId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.execute<{ free: boolean }>(sql`
    select case when pg_try_advisory_lock_shared(${environmentLock(environmentId)}) then pg_advisory_unlock_shared(${environmentLock(environmentId)}) else false end as free`, "objects");
  return row?.free === true;
});

/** Every Volume placement in the organization: one row per Volume the dashboard has a record for. */
export const listPlacements = Effect.fn("VolumePlacement.list")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select().from(volumePlacement).where(eq(volumePlacement.organizationId, organizationId));
  return rows.map(view);
});

const readRow = Effect.fn("VolumePlacement.readRow")(function* (organizationId: string, volumeId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(volumePlacement)
    .where(and(eq(volumePlacement.organizationId, organizationId), eq(volumePlacement.volumeId, volumeId)));
  return row;
});

/** Why the row can't change: the Deploy that took it still runs it, or the Store can't say whether it does. */
/** The refusal while a Deploy still runs the Volume's placement, else null. */
export const deployClaim = Effect.fn("VolumePlacement.deployClaim")(function* (organizationId: string, row: Pick<Row, "deploymentId"> | undefined) {
  if (row === undefined || row.deploymentId === null) return null;
  return yield* readStore(organizationId, { query: "deployment", id: row.deploymentId }).pipe(
    Effect.map((deployment) => deployment.in_flight ? DEPLOYING : null),
    Effect.catchTag("StoreRefused", () => Effect.succeed(UNCHECKED)),
  );
});

/** The row still has the claim it was checked with: a Deploy admitted since then stamped it, and keeps it. */
const unclaimedSince = (row: Row | undefined) =>
  row?.deploymentId == null ? isNull(volumePlacement.deploymentId) : eq(volumePlacement.deploymentId, row.deploymentId);

/**
 * Stage `staged` (null: nothing) as the Volume's placement for the next Deploy, once every Server can take part in it:
 * the organization can stage, and a born Volume goes only to Servers that check where its data began. Clearing a staged
 * placement starts no run, so it stays open while those gates are closed.
 */
export const stagePlacement = (
  organizationId: string,
  input: { readonly environment: EnvironmentRef; readonly volumeId: string; readonly staged: Placement | null; readonly mirrors: readonly MachineId[] },
) => input.staged === null
  ? writePlacement(organizationId, input)
  : unlessPlacementRefused(organizationId, unlessOriginRefused(organizationId, { ...input, placement: input.staged }, writePlacement(organizationId, input)));

/**
 * Stage `staged` (null: nothing) as the Volume's placement for the next Deploy, with no gate. The first write records
 * `mirrors`, the copies the user sees as mirrors today, since no earlier record says otherwise. Refused while a Deploy
 * runs the last one.
 */
export const writePlacement = Effect.fn("VolumePlacement.stage")(function* (
  organizationId: string,
  input: { readonly environment: EnvironmentRef; readonly volumeId: string; readonly staged: Placement | null; readonly mirrors: readonly MachineId[] },
) {
  const current = yield* readRow(organizationId, input.volumeId);
  const refusal = yield* deployClaim(organizationId, current);
  if (refusal !== null) return { ok: false, refusal } satisfies PlacementWrite;
  if (current?.staged?.seed !== undefined) return { ok: false, refusal: RESTORING } satisfies PlacementWrite;
  const { environmentId } = yield* resolveVolume(organizationId, input.environment, input.volumeId);
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.insert(volumePlacement).values({
    volumeId: input.volumeId,
    organizationId,
    environmentId,
    mirrors: [...input.mirrors],
    staged: input.staged,
  }).onConflictDoUpdate({
    target: volumePlacement.volumeId,
    set: { staged: input.staged, deploymentId: null, updatedAt: sql`now()` },
    setWhere: and(eq(volumePlacement.organizationId, organizationId), unclaimedSince(current)),
  }).returning();
  if (row === undefined) {
    if ((yield* readRow(organizationId, input.volumeId)) !== undefined) return { ok: false, refusal: DEPLOYING } satisfies PlacementWrite;
    return { ok: false, refusal: { code: "conflict", message: "This Volume belongs to another organization.", details: null } } satisfies PlacementWrite;
  }
  return { ok: true, placement: view(row) } satisfies PlacementWrite;
});

/**
 * Stage a new Volume restored from one restore point of `volumeId`: in one Store write, the source's mounts move to a
 * new Volume named `<source>-HHMM` (shortened to fit, suffixed when taken), and the row says the next Deploy copies the
 * point onto the source's primary. Refused with the planner's own refusal when the Deploy's seed run would refuse it, on
 * the members as that run observes them.
 */
export const stageRestore = Effect.fn("VolumePlacement.stageRestore")(function* (
  organizationId: string,
  by: Access | null,
  input: { readonly volumeId: string; readonly environment: EnvironmentRef; readonly guid: string; readonly name: string; readonly at: number },
) {
  const { inspect } = yield* VolumeCluster;
  const source = yield* resolveVolume(organizationId, input.environment, input.volumeId);
  const { environment, volumes } = yield* readStore(organizationId, { query: "volumes", environment: input.environment });
  const listed = volumes.find((volume) => volume.id === input.volumeId);
  const namespace = parseDockerVolumeName(source.dockerVolume)?.namespace;
  if (listed === undefined || namespace === undefined) return yield* Effect.die(`${source.volumeName} vanished from its Environment`);
  const id = randomUUID();
  const time = lossTime(new Date(input.at * 1000)).replace(":", "");
  const name = uniqueName(listed.name, volumes.map((volume) => volume.name), { tail: `-${time}` });
  const run = { kind: "seed", args: { into: { volumeId: id, dockerVolume: dockerVolumeName(namespace, id), name }, guid: input.guid, name: input.name } } as const;
  const members = yield* inspect(organizationId, input.environment, input.volumeId, run);
  if (!serversAnswer(members)) return { ok: false, refusal: UNANSWERED } satisfies PlacementWrite;
  const planned = planSeed({ ...run, volumeName: source.volumeName, orphan: false }, members);
  if (!planned.ok) return { ok: false, refusal: storeRefusal(planned.refusal) } satisfies PlacementWrite;
  const primary = planned.source.machine;
  const commands: BatchCommand[] = [
    ...listed.mounts.map((mount): BatchCommand => ({ command: "edit", environment: input.environment, expect: null, changes: [mountChange(mount.service, listed.name, null)] })),
    {
      command: "create_volume", id, environment: input.environment, name,
      storage: heldStorage(listed),
      storage_locked: true, shared_writes: listed.shared_writes, mounts: listed.mounts,
      restored_from: { volume: input.volumeId, at: input.at },
    },
  ];
  const seed: Seed = {
    sourceVolumeId: input.volumeId,
    sourceName: listed.name,
    dockerVolume: run.args.into.dockerVolume,
    point: { guid: input.guid, name: input.name, at: input.at },
  };
  const outcome = yield* whileStaging(environment.id, (held) => Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const holders = members.flatMap((member) => member.answered && member.view.copy?.newest?.guid === input.guid ? [member.machine.name] : []);
    const [deleting] = holders.length === 0 ? [] : yield* drizzle.select({ id: volumeRun.id }).from(volumeRun).where(and(
      eq(volumeRun.volumeId, input.volumeId), eq(volumeRun.kind, "delete_mirror"), inArray(volumeRun.state, ACTIVE_VOLUME_RUN_STATES),
      inArray(sql`${volumeRun.args} ->> 'slot'`, holders)));
    if (deleting !== undefined) return { ok: false, refusal: DELETING } satisfies PlacementWrite;
    // The row lands first: a Deploy admitted right after the batch commits must find it to stamp.
    const [row] = yield* drizzle.insert(volumePlacement).values({
      volumeId: id,
      organizationId,
      environmentId: environment.id,
      mirrors: [],
      staged: { primary: primary.id, mirrors: [], deletes: [], seed },
    }).returning();
    if (row === undefined) return yield* Effect.die("the restore's row was not written");
    const discard = drizzle.delete(volumePlacement).where(eq(volumePlacement.volumeId, id));
    const lost = yield* held.pipe(
      Effect.as(false),
      Effect.catchTag("LockLost", () => Effect.succeed(true)),
      Effect.onError(() => Effect.ignore(discard)),
    );
    if (lost) {
      yield* discard;
      return { ok: false, refusal: STARTING } satisfies PlacementWrite;
    }
    const written = yield* callStoreBy(organizationId, by, {
      operation: "write", command: { command: "batch", environment: input.environment, commands, expect: environment.revision },
    });
    if (!written.ok) {
      yield* discard;
      return { ok: false, refusal: written.refusal } satisfies PlacementWrite;
    }
    return { ok: true, placement: view(row) } satisfies PlacementWrite;
  }));
  return Option.getOrElse(outcome, () => ({ ok: false, refusal: STARTING }) satisfies PlacementWrite);
});

/**
 * Drop what the Volume has staged. Refused while a Deploy runs it. A staged restore also takes back its Store half while
 * it is still staged: the new Volume, and the source's mounts it took over.
 */
export const discardPlacement = Effect.fn("VolumePlacement.discard")(function* (
  organizationId: string, by: Access | null, volumeId: string, environment: EnvironmentRef,
) {
  const current = yield* readRow(organizationId, volumeId);
  if (current === undefined) return { ok: true, placement: null } satisfies PlacementDiscard;
  const refusal = yield* deployClaim(organizationId, current);
  if (refusal !== null) return { ok: false, refusal } satisfies PlacementDiscard;
  const unchanged = and(eq(volumePlacement.volumeId, current.volumeId), unclaimedSince(current));
  const database = yield* Database;
  const seed = current.staged?.seed;
  if (seed !== undefined) {
    return yield* database.transaction(Effect.gen(function* () {
      // Held, no restore's Store write and no Deploy's admission is half done: a missing Volume is gone.
      if (!(yield* tryExclusive(current.environmentId))) return { ok: false, refusal: STARTING } satisfies PlacementDiscard;
      const read = yield* readStore(organizationId, { query: "volumes", environment });
      if (read.environment.id !== current.environmentId) return { ok: false, refusal: ELSEWHERE } satisfies PlacementDiscard;
      const restored = read.volumes.find((volume) => volume.id === volumeId);
      // A Deploy took the Volume even if its stamp failed. The row is what fails that Deploy before it mounts the Volume empty.
      if (restored !== undefined && restored.change !== "create") return { ok: false, refusal: DEPLOYING } satisfies PlacementDiscard;
      const source = read.volumes.find((volume) => volume.id === seed.sourceVolumeId);
      const commands: BatchCommand[] = restored === undefined ? [] : [
        { command: "discard", environment, path: volumeNodePath(restored.name), version: null },
        ...restored.mounts
          .filter((mount) => source !== undefined && !source.mounts.some((held) => held.service === mount.service))
          .map((mount): BatchCommand => ({ command: "discard", environment, path: mountPath(mount.service, seed.sourceName), version: null })),
      ];
      if (commands.length > 0) {
        const written = yield* callStoreBy(organizationId, by, { operation: "write", command: { command: "batch", environment, commands } });
        if (!written.ok) return { ok: false, refusal: written.refusal } satisfies PlacementDiscard;
      }
      const { drizzle } = yield* Database;
      const [deleted] = yield* drizzle.delete(volumePlacement).where(unchanged).returning();
      if (deleted === undefined) return { ok: false, refusal: DEPLOYING } satisfies PlacementDiscard;
      // The Volume was never seeded, so a Redeploy of a revision that froze it would mount it empty.
      yield* drizzle.insert(failedRestore).values({ volumeId, organizationId }).onConflictDoNothing();
      return { ok: true, placement: null } satisfies PlacementDiscard;
    })).pipe(Effect.catchTag("DatabasePostCommitFailure", Effect.die));
  }
  const { drizzle } = database;
  const [row] = yield* drizzle.update(volumePlacement)
    .set({ staged: null, deploymentId: null, updatedAt: sql`now()` })
    .where(unchanged)
    .returning();
  if (row === undefined) return { ok: false, refusal: DEPLOYING } satisfies PlacementDiscard;
  return { ok: true, placement: view(row) } satisfies PlacementDiscard;
});

export const RESTORE_FAILED: StoreRefusal = { code: "conflict", message: "Restore failed. Restore again.", details: null };

/**
 * Whether Deployment `deploymentId`'s revision holds a restored Volume whose copy failed or was discarded: shipping it again mounts it empty.
 * Marks are kept for good: that revision can be retried however long after its restore was discarded.
 */
export const holdsFailedRestore = Effect.fn("VolumePlacement.holdsFailedRestore")(function* (organizationId: string, deploymentId: string) {
  const { nodes } = yield* readStore(organizationId, { query: "deployment", id: deploymentId });
  const held = nodes.flatMap((node) => node.type === "volume" ? [node.id] : []);
  if (held.length === 0) return false;
  const { drizzle } = yield* Database;
  const failed = yield* drizzle.select({ volumeId: failedRestore.volumeId }).from(failedRestore)
    .where(and(eq(failedRestore.organizationId, organizationId), inArray(failedRestore.volumeId, held))).limit(1);
  return failed.length > 0;
});

/** Whether Deployment `id` still runs the rows it holds, waits queued for the next admission to supersede it, or never will. */
const holderState = (organizationId: string, id: string) => readStore(organizationId, { query: "deployment", id }).pipe(
  Effect.map((deployment) => !deployment.in_flight ? "ended" : deployment.status === "queued" ? "queued" : "running"),
  Effect.catchIf(refusedWith("not_found"), () => Effect.succeed("ended" as const)),
  Effect.catchTag("StoreRefused", () => Effect.succeed("running" as const)),
);

/**
 * Writes `command` through `write`, where every path to the Store meets it: the dashboard, the CLI, MCP and the agent.
 * An admitted Deploy takes the placements staged in its Environment, and only one admit stamps: a Redeploy ships what
 * its Deployment froze, so they wait for the next Deploy. The Deploy is refused `confirmation_required`, as the Store
 * refuses one that deletes Volumes, unless it names each Volume whose copy or writes go, and `unavailable` while the
 * Servers can't be asked what they hold. The Environment's lock is held from that check to the stamp: a restore staged
 * meanwhile waits for the next Deploy whole, and an edit staged meanwhile waits and then finds the Deploy holds its row.
 * The names consumed here leave `accept_volume_loss`, since the Store refuses a name it doesn't delete itself.
 */
export const writeAdmitted = <R>(
  organizationId: string,
  command: ConfigCommand,
  write: (command: ConfigCommand) => Effect.Effect<ConfigCommitted, StoreRefused, R>,
) => Effect.gen(function* () {
  const { inspect } = yield* VolumeCluster;
  if (command.command === "admit" && command.admit === "retry") {
    if (yield* holdsFailedRestore(organizationId, command.deployment)) return yield* new StoreRefused(RESTORE_FAILED);
    return yield* write(command);
  }
  if (command.command !== "admit" || command.admit !== "deploy") return yield* write(command);
  const database = yield* Database;
  const { environment } = yield* readStore(organizationId, { query: "volumes", environment: command.environment });
  let written: ConfigCommitted | undefined;
  return yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`select pg_advisory_xact_lock_shared(${environmentLock(environment.id)})`);
    const locked = yield* drizzle.select().from(volumePlacement)
      .where(and(eq(volumePlacement.organizationId, organizationId), eq(volumePlacement.environmentId, environment.id), isNotNull(volumePlacement.staged)))
      .orderBy(volumePlacement.volumeId)
      .for("update");
    // A Deploy admitted alongside, under the shared lock, keeps what it stamped while the Store still runs it. One the Store
    // superseded or ended never runs its rows again, so this one takes them over, and those of a queued one this write
    // supersedes unless it starts first. The rows stay locked while the Store answers.
    const holders = [...new Set(locked.flatMap((row) => row.deploymentId ?? []))];
    const states = yield* Effect.forEach(holders, (id) => holderState(organizationId, id));
    const ended = holders.filter((_, index) => states[index] === "ended");
    const queued = holders.filter((_, index) => states[index] === "queued");
    const rows = locked.filter((row) => row.deploymentId === null || ended.includes(row.deploymentId) || queued.includes(row.deploymentId));
    // Read under the lock: a restore staged before it has landed or never will, so a seeded Volume missing is gone.
    const { volumes } = rows.length === 0 ? { volumes: [] } : yield* readStore(organizationId, { query: "volumes", environment: command.environment });
    const listed = rows.flatMap((row) => {
      const volume = volumes.find((entry) => entry.id === row.volumeId);
      return volume === undefined ? [] : [{ row, volume }];
    });
    // A Volume the Deploy deletes loses every copy; the Store confirms that itself, with its own details.
    const kept = listed.filter(({ volume }) => volume.change !== "delete");
    // Asked together, a silent Server costs the admission one timeout, not one per Volume.
    const members = yield* Effect.forEach(kept, ({ row }) => inspect(organizationId, command.environment, row.volumeId), { concurrency: "unbounded" })
      .pipe(Effect.option);
    if (Option.isNone(members)) return yield* new StoreRefused(NO_ANSWER);
    const lost = kept.flatMap(({ row, volume }, index) => {
      const answered = members.value[index] ?? [];
      return placementLosses(placementChanges({ id: volume.id, name: volume.name }, answered, view(row)), answered);
    });
    const taken = listed.map(({ row }) => row.volumeId);
    const names = [...new Set(lost.map(({ volume }) => volume.name))];
    const accepted = command.accept_volume_loss ?? [];
    const store = command.version == null ? command.version : storeVersion(command.version);
    if (!names.every((name) => accepted.includes(name)) || (lost.length > 0 && command.version !== lossVersion(store ?? "", lost))) {
      const version = lossVersion(store ?? (yield* readStore(organizationId, { query: "diff", environment: command.environment })).version, lost);
      return yield* new StoreRefused({
        code: "confirmation_required",
        message: `Deploying loses data of ${names.join(", ")}. Accept each by name`,
        details: {
          volumes: lossByVolume(lost),
          accept: [...new Set([...accepted, ...names])],
          version,
        },
      });
    }
    written = yield* write({ ...command, version: store, accept_volume_loss: accepted.filter((name) => !names.includes(name)) });
    if (written.written === "deployment" && written.status !== "applied") {
      const after = yield* Effect.forEach(queued, (id) => holderState(organizationId, id));
      // Each Volume's runs delete only the copies this confirm named, as the Servers reported them.
      const confirmed = new Map(taken.map((volumeId) => [volumeId, lost.flatMap(({ volume, copy }) => volume.id === volumeId && copy !== null ? [copy] : [])]));
      yield* stampPlacements(organizationId, taken, written.id, [...ended, ...queued.filter((_, index) => after[index] === "ended")], confirmed);
    }
    return written;
  })).pipe(
    // The Store write committed: nothing after it may answer as its refusal. The rows stay staged for the next Deploy.
    Effect.catchCause((cause) => written === undefined
      ? Effect.failCause(cause)
      : Effect.logWarning("A committed Deploy didn't take its Volume placements.", cause).pipe(Effect.as(written))),
    Effect.catchTags({ SqlError: Effect.die, DatabasePostCommitFailure: Effect.die }),
  );
}).pipe(Effect.withSpan("VolumePlacement.writeAdmitted"));

/**
 * Deploy `deploymentId` takes the placements staged on `volumeIds` that no other Deploy holds, or one of `ended` held,
 * with the copies its confirm named on each: the only ones its runs may delete when they may hold writes no other
 * Server has.
 */
export const stampPlacements = Effect.fn("VolumePlacement.stamp")(function* (
  organizationId: string, volumeIds: readonly string[], deploymentId: string, ended: readonly string[] = [],
  confirmed: ReadonlyMap<string, readonly ConfirmedCopy[]> = new Map(),
) {
  if (volumeIds.length === 0) return;
  const { drizzle } = yield* Database;
  const byVolume = JSON.stringify(Object.fromEntries(volumeIds.map((volumeId) => [volumeId, confirmed.get(volumeId) ?? []])));
  yield* drizzle.update(volumePlacement)
    .set({ deploymentId, staged: sql`${volumePlacement.staged} - 'unreached'`, confirmed: sql`${byVolume}::jsonb -> ${volumePlacement.volumeId}`, updatedAt: sql`now()` })
    .where(and(
      eq(volumePlacement.organizationId, organizationId),
      inArray(volumePlacement.volumeId, [...volumeIds]),
      isNotNull(volumePlacement.staged),
      or(isNull(volumePlacement.deploymentId), inArray(volumePlacement.deploymentId, [...ended])),
    ));
});

const NOT_OLD = { message: "Not an old copy" };

export const deleteOldCopy = Effect.fn("VolumePlacement.deleteOldCopy")(function* (
  organizationId: string,
  userId: string | null,
  input: { readonly volumeId: string; readonly environment: EnvironmentRef; readonly server: string; readonly copy: ShownCopy | null },
) {
  const { inspect } = yield* VolumeCluster;
  const row = yield* readRow(organizationId, input.volumeId);
  const busy = yield* deployClaim(organizationId, row);
  if (busy !== null) return { ok: false, refusal: { message: busy.message } } as const;
  const members = yield* inspect(organizationId, input.environment, input.volumeId);
  const old = oldCopies(observePlacement(members), row === undefined ? null : view(row)).find((copy) => copy.server.name === input.server);
  if (old === undefined) return { ok: false, refusal: NOT_OLD } as const;
  const run = {
    volumeId: input.volumeId, environment: input.environment, kind: "delete_mirror",
    args: { slot: input.server, confirmed_name: null, role: "old_copy" },
  } as const;
  const planned = yield* planVolumeRun(organizationId, run);
  if (!planned.ok) return { ok: false, refusal: { message: planned.refusal.message } } as const;
  const held = members.find((member) => member.machine.id === old.server.id);
  const point = held?.answered === true ? held.view.copy?.newest?.guid ?? null : null;
  // The person deletes the copy the dialog showed them, and nothing once its Server reports another.
  const copies = "copies" in planned ? [...(planned.copies ?? [])] : [];
  const shown = input.copy;
  const same = shown !== null && copies.length === 1 && copies.every((copy) =>
    copy.machine === old.server.id && copy.slot === shown.slot && copy.newest === shown.newest && copy.written_here === shown.written_here);
  if (!same) return { ok: false, refusal: { message: `${input.server}'s copy changed since you opened Delete, so nothing was deleted. Look at it again before you delete it` } } as const;
  const confirmed = { by: "person" as const, copies };
  const requested = yield* requestUnclaimedRun({ userId, organizationId, confirmed }, { ...run, args: { ...run.args, machine: old.server.id } }, { server: old.server.id, point });
  return requested.ok ? { ok: true, run: requested.run } as const : { ok: false, refusal: { message: requested.refusal.message } } as const;
});

/** The Cluster time an old copy's delete may spend asking its Server, with the Volume's placement and lane locked. */
export const OLD_COPY_CLUSTER_BUDGET_MS = 10_000;

/** An old copy's delete its Server refused after the run was inserted: the transaction rolls the run back. */
class NotDeleted extends Data.TaggedError("NotDeleted")<{ readonly refusal: StoreRefusal | typeof NOT_OLD }> {}

/**
 * Requests `run` unless a Deploy still runs the Volume's placement, or, for an old copy's delete, the staged placement
 * keeps the copy, a restore reads its `point`, or its Server no longer reports it as an old copy. The row lock makes the
 * check and the insert one step against writeAdmitted's stamp and staging: a Deploy stamped after it finds the run going
 * and waits for it. The Environment's lock, shared, does the same against stageRestore.
 */
export const requestUnclaimedRun = Effect.fn("VolumePlacement.requestUnclaimedRun")(function* (
  caller: Caller,
  input: { readonly volumeId: string; readonly environment: EnvironmentRef } & Extract<VolumeRunInput, { kind: "delete_mirror" }>,
  deletes: { readonly server: MachineId; readonly point: string | null } | null = null,
) {
  const { inspect } = yield* VolumeCluster;
  const database = yield* Database;
  const volume = yield* resolveVolume(caller.organizationId, input.environment, input.volumeId);
  const admitted = yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    if (deletes !== null) yield* drizzle.execute(sql`select pg_advisory_xact_lock_shared(${environmentLock(volume.environmentId)})`);
    const [row] = yield* drizzle.select().from(volumePlacement)
      .where(and(eq(volumePlacement.organizationId, caller.organizationId), eq(volumePlacement.volumeId, input.volumeId))).for("update");
    const busy = yield* deployClaim(caller.organizationId, row);
    if (busy !== null) return { ok: false, refusal: busy } as const;
    const kept = row?.staged == null ? [] : [row.staged.primary, ...row.staged.mirrors];
    if (deletes !== null && kept.includes(deletes.server)) return { ok: false, refusal: NOT_OLD } as const;
    const [reading] = deletes?.point == null ? [] : yield* drizzle.select({ volumeId: volumePlacement.volumeId }).from(volumePlacement).where(and(
      eq(volumePlacement.organizationId, caller.organizationId),
      sql`${volumePlacement.staged} -> 'seed' ->> 'sourceVolumeId' = ${input.volumeId}`,
      sql`${volumePlacement.staged} -> 'seed' -> 'point' ->> 'guid' = ${deletes.point}`));
    if (reading !== undefined) return { ok: false, refusal: READ } as const;
    const requested = yield* admitRun(caller, input, volume, randomUUID());
    if (deletes === null || !requested.ok) return requested;
    // Asked once this run holds the lane, so the Server's answer stands: only a run makes a copy a mirror, one still
    // going refused this insert, and one admitted from here waits on it. The row's mirrors may be stale.
    const members = yield* inspect(caller.organizationId, input.environment, input.volumeId).pipe(
      withClusterBudget(OLD_COPY_CLUSTER_BUDGET_MS),
      Effect.map(Option.some),
      Effect.catch((error) => error instanceof ClusterOutOfTime || unreachable(error) ? Effect.succeedNone : Effect.fail(error)),
      Effect.catchIf((error) => error instanceof ClusterNotConnected, () => Effect.fail(new NotDeleted({ refusal: NOT_CONNECTED }))),
    );
    const held = Option.isNone(members) ? undefined : members.value.find((member) => member.machine.id === deletes.server);
    if (Option.isNone(members) || held?.answered !== true) return yield* new NotDeleted({ refusal: NO_ANSWER });
    const old = oldCopies(observePlacement(members.value), row === undefined ? null : view(row)).some((copy) => copy.server.id === deletes.server);
    if (!old) return yield* new NotDeleted({ refusal: NOT_OLD });
    return requested;
  })).pipe(Effect.catchIf((error) => error instanceof NotDeleted, ({ refusal }) => Effect.succeed({ ok: false, refusal } as const)));
  return "owed" in admitted && !admitted.ok ? yield* nameRefusal(admitted) : admitted;
});
