import "@tanstack/react-start/server-only";
import type { EnvironmentRef, ExpectedCopy, MachineId, Snapshot, SnapshotGuid, VolumeCopy } from "@ployz/sdk";
import { and, eq, inArray, sql } from "drizzle-orm";
import { Effect, Option, Semaphore } from "effect";
import { ClusterOutOfTime } from "#/modules/runtime/organization-runtime.server";
import { originUpgradeMessage } from "#/modules/runtime/daemon-release";
import { volumePlacement } from "#/modules/volume-placement/tables";
import { slotRole } from "#/modules/volume-placement/volume-placement";
import { deployClaim } from "#/modules/volume-placement/volume-placement.server";
import { expectOf, mayReplace, roleOf, upgradeFirst } from "#/modules/volume-run/plan";
import { volumeMirrorStatus } from "#/modules/volume-copies/mirror-sync/tables";
import { volumeRun } from "#/modules/volume-run/tables";
import { ACTIVE_VOLUME_RUN_STATES, type AnsweredMember, copyName, type MachineRef, type Member, unheardOf } from "#/modules/volume-run/volume-run";
import { type CopyAnswer, DRAIN_MS, SwitchAttemptError, type Unpromoting, VolumeCluster } from "#/modules/volume-run/volume-run.cluster.server";
import { requestVolumeRun, rowlessGen } from "#/modules/volume-run/volume-run.rows.server";
import { type Held, whileLocked } from "#/server/advisory-lock.server";
import { Database } from "#/server/database.server";

export type SyncedVolume = {
  readonly volumeId: string;
  readonly name: string;
  readonly dockerVolume: string;
  readonly environment: EnvironmentRef;
};

/** What one sync did with one mirror. */
export type MirrorStep =
  | { readonly kind: "handed_off"; readonly mirror: string; readonly target: string }
  | { readonly kind: "pulling"; readonly mirror: string; readonly target: string }
  | { readonly kind: "current"; readonly mirror: string; readonly snapshot: string }
  | { readonly kind: "refused"; readonly mirror: string; readonly message: string }
  | { readonly kind: "followed"; readonly mirror: string }
  | { readonly kind: "unknown"; readonly server: string }
  | { readonly kind: "unasked"; readonly server: string; readonly why: string };

/** What one sync of one Volume did. A sync never opens a lane except to demote a primary that came back. */
export type MirrorSync =
  | { readonly kind: "running" }
  | { readonly kind: "covered"; readonly run: { readonly id: string; readonly kind: string } }
  | { readonly kind: "deploying"; readonly message: string }
  | { readonly kind: "unanswered"; readonly servers: readonly string[] }
  | { readonly kind: "lacks"; readonly lacks: readonly string[] }
  | { readonly kind: "waiting" }
  | { readonly kind: "no_mirror" }
  | { readonly kind: "no_writer" }
  | { readonly kind: "cutting"; readonly server: string }
  | { readonly kind: "demoting"; readonly run: string }
  | { readonly kind: "refused"; readonly message: string }
  | { readonly kind: "unknown"; readonly server: string }
  | { readonly kind: "unasked"; readonly server: string; readonly why: string }
  | { readonly kind: "failed" }
  | { readonly kind: "synced"; readonly mirrors: readonly MirrorStep[] };

export type PullFailure = { readonly mirror: string; readonly target: string; readonly failure: string };

export type MirrorSyncAnswer = { readonly reported: readonly PullFailure[]; readonly sync: MirrorSync; readonly lines: readonly string[] };


type Slot = Extract<VolumeCopy, { kind: "slot" }>;
type SlotMember = AnsweredMember & { readonly view: { readonly copy: Slot } };

/**
 * A Server's answer, or why it couldn't be asked: a mirror skips the round and the others still get theirs. A request
 * whose reply never came back is `unanswered`: the Server may have taken it. One never sent is `unasked`, its message
 * saying why: the sync's Cluster time ran out, after which every later request is, its session didn't open, or the
 * Cluster's dial to the Server failed. A failure the Server sent without a refusal is `failed`.
 */
type MirrorAnswer = CopyAnswer | { readonly ok: false; readonly reason: "failed" | "unanswered" | "unasked"; readonly copy: null; readonly message: string };

const isSlot = (member: Member): member is SlotMember => member.answered && member.view.copy?.kind === "slot";
const pullingTo = (copy: Slot) => copy.pull !== null && copy.pull.failure === null ? copy.pull.target : null;

export const failureLines = (reported: readonly PullFailure[]) =>
  reported.map(({ mirror, target, failure }) => `${mirror} could not receive ${target}: ${failure}`);

/** One line per thing the sync did or did not do, for the log and for whoever asked. */
export function syncLines(name: string, { reported, sync }: Omit<MirrorSyncAnswer, "lines">): string[] {
  return [...failureLines(reported), ...outcomeLines(name, sync)];
}

const mayHaveReached = (name: string, server: string) =>
  `${server} didn't answer in time, so ${name}'s sync may have reached it; volume sync ${name} again says where its mirrors got to`;

function outcomeLines(name: string, sync: MirrorSync): string[] {
  switch (sync.kind) {
    case "running":
      return [`skipped ${name}, another sync of it is running`];
    case "covered":
      return [sync.run.kind === "move"
        ? `${name} refresh is covered by move run ${sync.run.id}`
        : `skipped ${name}, ${sync.run.kind} run ${sync.run.id} is open`];
    case "deploying":
      return [`skipped ${name}: ${sync.message}`];
    case "unanswered":
      return [`skipped ${name}, ${sync.servers.join(", ")} ${sync.servers.length === 1 ? "isn't" : "aren't"} answering`];
    case "lacks":
      return [`skipped ${name}: ${sync.lacks.join("; ")}`];
    case "waiting":
      return [`skipped ${name}, waiting for every server's report`];
    case "no_mirror":
      return [`${name} has no mirror`];
    case "no_writer":
      return [`skipped ${name}, it has no writer`];
    case "cutting":
      return [`skipped ${name}, its writer on ${sync.server} is mid-move; volume release ${name} ends it`];
    case "demoting":
      return [`${name} has two primaries; run ${sync.run} makes the older one read-only`];
    case "refused":
      return [`skipped ${name}: ${sync.message}`];
    case "unknown":
      return [mayHaveReached(name, sync.server)];
    case "unasked":
      return [`skipped ${name}, ${sync.why} before asking ${sync.server} for a snapshot`];
    case "failed":
      return [`${name}'s sync failed before it finished; volume sync ${name} tries again`];
    case "synced":
      return sync.mirrors.map((step) => {
        switch (step.kind) {
          case "handed_off":
            return `${step.mirror} is pulling ${step.target}`;
          case "pulling":
            return `still pulling ${step.target} on ${step.mirror}`;
          case "current":
            return `${step.mirror} already holds ${step.snapshot}`;
          case "refused":
            return `${step.mirror} refused the pull: ${step.message}`;
          case "followed":
            return `skipped ${step.mirror}, its writer keeps it current`;
          case "unknown":
            return mayHaveReached(name, step.server);
          case "unasked":
            return `didn't ask ${step.server} to pull ${name}, ${step.why}`;
        }
      });
  }
}

const recordFailure = Effect.fn("MirrorSync.recordFailure")(function* (organizationId: string, volumeId: string, machineId: MachineId, target: string, failure: string) {
  const { drizzle } = yield* Database;
  yield* drizzle.insert(volumeMirrorStatus)
    .values({ organizationId, volumeId, machineId, failedAt: sql`now()`, failedSnapshot: target, failure, updatedAt: sql`now()` })
    .onConflictDoUpdate({
      target: [volumeMirrorStatus.volumeId, volumeMirrorStatus.machineId],
      set: { failedAt: sql`now()`, failedSnapshot: target, failure, updatedAt: sql`now()` },
    });
});

/**
 * A pull that landed; `matched` when the mirror is at the writer's newest as of now. Otherwise the mirror holds the
 * writer's data as of the snapshot's taking, so a mirror that never catches a written Volume still dates its data.
 */
const recordSuccess = Effect.fn("MirrorSync.recordSuccess")(function* (
  organizationId: string, volumeId: string, machineId: MachineId, snapshot: Snapshot, matched: boolean,
) {
  const { drizzle } = yield* Database;
  const matchedAt = matched ? sql`now()` : new Date(snapshot.created_unix_seconds * 1000);
  yield* drizzle.insert(volumeMirrorStatus)
    .values({ organizationId, volumeId, machineId, okAt: sql`now()`, okSnapshot: snapshot.name, matchedAt, updatedAt: sql`now()` })
    .onConflictDoUpdate({
      target: [volumeMirrorStatus.volumeId, volumeMirrorStatus.machineId],
      set: {
        okAt: sql`now()`,
        okSnapshot: snapshot.name,
        matchedAt: sql`greatest(${volumeMirrorStatus.matchedAt}, ${matchedAt})`,
        updatedAt: sql`now()`,
      },
    });
});

/** Answers with `sync`'s lines, logging each. */
const answerFor = (organizationId: string, volume: SyncedVolume) => (reported: readonly PullFailure[], sync: MirrorSync) => {
  const lines = syncLines(volume.name, { reported, sync });
  return Effect.as(Effect.forEach(lines, (line) => Effect.logInfo(line, { organizationId, volumeId: volume.volumeId })), {
    reported, sync, lines,
  } satisfies MirrorSyncAnswer);
};

/**
 * The writer reuses a snapshot name it already holds, so each sync names its own. Postgres never hands out a transaction
 * id twice, and the time in front keeps the round above a lane run's.
 */
const snapshotRound = Effect.fn("MirrorSync.snapshotRound")(function* () {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.execute<{ xid: string }>(sql`select pg_current_xact_id()::text as xid`, "objects");
  return `${Date.now()}${row?.xid ?? ""}`;
});

/**
 * The one mirror sync: the 15-minute cron, a user's sync and Refresh now, and the refresh after a Deploy all run it.
 * It reports each failed pull once, before anything else, so neither an open lane nor a failure later in the sync hides
 * one. With a lane open it says why it does nothing. Otherwise it snapshots the writer and hands each idle mirror the
 * pull, without waiting for it.
 */
const syncOnce = Effect.fn("MirrorSync.sync")(function* (organizationId: string, volume: SyncedVolume, held: Held) {
  const { observe, ask } = yield* VolumeCluster;
  const { drizzle } = yield* Database;
  const answer = answerFor(organizationId, volume);
  const reported: PullFailure[] = [];
  return yield* Effect.gen(function* () {
    const members = yield* observe(organizationId, volume.dockerVolume);
    const [placement] = yield* drizzle.select().from(volumePlacement)
      .where(and(eq(volumePlacement.organizationId, organizationId), eq(volumePlacement.volumeId, volume.volumeId)));
    const mirrors = members.filter(isSlot).filter((member) => slotRole(member.view.copy) === "mirror");

    const statuses = mirrors.length === 0 ? [] : yield* drizzle.select().from(volumeMirrorStatus).where(and(
      eq(volumeMirrorStatus.volumeId, volume.volumeId),
      inArray(volumeMirrorStatus.machineId, mirrors.map((member) => member.machine.id)),
    ));
    for (const member of mirrors) {
      const { pull } = member.view.copy;
      if (pull?.failure == null) continue;
      const status = statuses.find((row) => row.machineId === member.machine.id);
      if (status?.failedSnapshot === pull.target && status.failure === pull.failure) continue;
      yield* recordFailure(organizationId, volume.volumeId, member.machine.id, pull.target, pull.failure);
      reported.push({ mirror: copyName(volume.name, member.machine.name), target: pull.target, failure: pull.failure });
    }

    // Read before the lane check, so a lane opened after that check carries a higher gen and fences this sync.
    const gen = yield* rowlessGen(volume.volumeId);
    const [lane] = yield* drizzle.select({ id: volumeRun.id, kind: volumeRun.kind }).from(volumeRun)
      .where(and(eq(volumeRun.volumeId, volume.volumeId), inArray(volumeRun.state, [...ACTIVE_VOLUME_RUN_STATES]))).limit(1);
    if (lane !== undefined) return yield* answer(reported, { kind: "covered", run: lane });
    const claim = yield* deployClaim(organizationId, placement);
    if (claim !== null) return yield* answer(reported, { kind: "deploying", message: claim.message });

    const unheard = unheardOf(members);
    if (unheard.lacks.length > 0) return yield* answer(reported, { kind: "lacks", lacks: unheard.lacks });
    if (unheard.silent.length > 0) return yield* answer(reported, { kind: "unanswered", servers: unheard.silent });
    if (unheard.waiting) return yield* answer(reported, { kind: "waiting" });
    const answered = members.filter((member): member is AnsweredMember => member.answered);
    const roots = answered.filter((member) => roleOf(member) === "writer" || roleOf(member) === "cutting");
    if (roots.length > 1) {
      const demote = yield* requestVolumeRun({ userId: null, organizationId }, {
        volumeId: volume.volumeId, environment: volume.environment, kind: "sync", args: { full: false },
      });
      return yield* answer(reported, demote.ok ? { kind: "demoting", run: demote.run.id } : { kind: "refused", message: demote.refusal.message });
    }
    if (mirrors.length === 0) return yield* answer(reported, { kind: "no_mirror" });
    const [writer] = roots;
    if (writer?.view.copy?.kind !== "root") return yield* answer(reported, { kind: "no_writer" });
    if (roleOf(writer) === "cutting") return yield* answer(reported, { kind: "cutting", server: writer.machine.name });
    const epoch = writer.view.copy.epoch;
    // A born Volume's copies go only between Servers that check where its data began, so none is pulled once one can't.
    if ([writer, ...mirrors].some((member) => member.view.copy?.origin != null)) {
      const unchecked = [writer, ...mirrors].filter((member) => member.checksOrigins !== true).map((member) => member.machine.name);
      if (unchecked.length > 0) return yield* answer(reported, { kind: "refused", message: originUpgradeMessage(volume.name, unchecked) });
    }

    const asker = { organizationId, dockerVolume: volume.dockerVolume, volumeName: volume.name, gen };
    const steps: MirrorStep[] = [];
    const named = (member: Member) => copyName(volume.name, member.machine.name);
    const setCopy = (machine: MachineRef, expect: ExpectedCopy, want: Unpromoting, adds?: SnapshotGuid) => held.pipe(Effect.andThen(ask(asker, machine, expect, want, adds).pipe(
      Effect.catchIf(
        (error) => error instanceof ClusterOutOfTime,
        (error) => Effect.succeed<MirrorAnswer>({ ok: false, reason: error.inFlight ? "unanswered" : "unasked", copy: null, message: "the sync ran out of time" }),
      ),
      Effect.catchIf(
        (error) => error instanceof SwitchAttemptError,
        (error) => Effect.succeed<MirrorAnswer>(error.reach === "unreached"
          ? { ok: false, reason: "unasked", copy: null, message: `the dial to ${machine.name} failed` }
          : { ok: false, reason: error.reach === "unanswered" ? "unanswered" : "failed", copy: null, message: error.message }),
      ),
      Effect.catch((error) => Effect.logWarning(`could not open a session to ask ${machine.name}`, { organizationId, volumeId: volume.volumeId, error }).pipe(
        Effect.as<MirrorAnswer>({ ok: false, reason: "unasked", copy: null, message: "Cloud couldn't reach the Cluster" }),
      )),
    )));
    /** `adds` is the Writer's snapshot the pull adds to, so the ask knows it can't replace the slot. */
    const pull = (member: SlotMember, copy: Slot, target: string, adds: SnapshotGuid | undefined) =>
      setCopy(member.machine, expectOf(copy), { kind: "mirror", from: writer.address, target, drain: DRAIN_MS }, adds);

    // A Server without keep-written replaces a slot it can't pull an incremental onto, whatever the slot holds, so it
    // is asked only for a pull that can't: a new one from the Writer's newest, or one whose target is still the
    // Writer's newest, so no snapshot since pruned the base it pulls from.
    const writerNewest = writer.view.copy.newest;
    const replaces = (member: SlotMember, target: string | null) => member.keepsWritten !== true
      && (target === null ? mayReplace(member, writer) : writerNewest?.name !== target);
    const refusedOlder = (member: SlotMember) =>
      ({ kind: "refused", mirror: named(member), message: upgradeFirst(volume.name, member.machine.name, "pull") }) as const;

    // The Machine finishes a landed pull only when asked for it again, so resend each pull before calling it busy.
    const busy: MirrorStep[] = [];
    const idle: { readonly member: SlotMember; readonly copy: Slot }[] = [];
    for (const member of mirrors) {
      const { copy } = member.view;
      const target = pullingTo(copy);
      if (target === null) {
        idle.push({ member, copy });
        continue;
      }
      // Refused, it pulls nothing, so the snapshot below takes nothing from it.
      if (replaces(member, target)) {
        steps.push(refusedOlder(member));
        continue;
      }
      const resent = yield* pull(member, copy, target, writerNewest?.name === target ? copy.newest?.guid : undefined);
      if (!resent.ok && resent.reason === "followed") steps.push({ kind: "followed", mirror: named(member) });
      else if (resent.ok && resent.copy?.kind === "slot" && resent.copy.pull === null) idle.push({ member, copy: resent.copy });
      else if (resent.ok || resent.reason === "busy") busy.push({ kind: "pulling", mirror: named(member), target });
      else if (resent.reason === "unanswered") busy.push({ kind: "unknown", server: member.machine.name });
      else if (resent.reason === "unasked") busy.push({ kind: "unasked", server: member.machine.name, why: resent.message });
      else busy.push({ kind: "refused", mirror: named(member), message: resent.message });
    }
    // A writer keeps its newest two snapshots, so a new one while a pull runs could prune that pull's source.
    if (busy.length > 0) return yield* answer(reported, { kind: "synced", mirrors: [...steps, ...busy] });

    const snapshot = yield* setCopy(writer.machine, { kind: "writer", epoch }, { kind: "snapshot", name: `w-${epoch}-${yield* snapshotRound()}` });
    if (!snapshot.ok) {
      const server = writer.machine.name;
      if (snapshot.reason === "unanswered") return yield* answer(reported, { kind: "unknown", server });
      if (snapshot.reason === "unasked") return yield* answer(reported, { kind: "unasked", server, why: snapshot.message });
      return yield* answer(reported, { kind: "refused", message: snapshot.message });
    }
    const target: Snapshot | null = snapshot.copy?.newest ?? null;
    if (target === null) return yield* answer(reported, { kind: "refused", message: `${named(writer)} made no snapshot` });

    for (const { member, copy } of idle) {
      if (copy.pull === null && copy.newest?.guid === target.guid) {
        yield* recordSuccess(organizationId, volume.volumeId, member.machine.id, target, true);
        steps.push({ kind: "current", mirror: named(member), snapshot: target.name });
        continue;
      }
      if (copy.pull === null && copy.newest !== null) {
        const status = statuses.find((row) => row.machineId === member.machine.id);
        if (status?.okSnapshot !== copy.newest.name) yield* recordSuccess(organizationId, volume.volumeId, member.machine.id, copy.newest, false);
      }
      // The copy a resend just finished, not the one observed before it.
      if (replaces({ ...member, view: { ...member.view, copy } }, null)) {
        const refused = refusedOlder(member);
        yield* recordFailure(organizationId, volume.volumeId, member.machine.id, target.name, refused.message);
        steps.push(refused);
        continue;
      }
      const handed = yield* pull(member, copy, target.name, writerNewest?.guid);
      const pulling = handed.copy?.kind === "slot" ? pullingTo(handed.copy) : null;
      if (handed.ok) {
        steps.push({ kind: "handed_off", mirror: named(member), target: target.name });
      } else if (handed.reason === "followed") {
        steps.push({ kind: "followed", mirror: named(member) });
      } else if (handed.reason === "busy" || pulling !== null) {
        steps.push({ kind: "pulling", mirror: named(member), target: pulling ?? target.name });
      } else if (handed.reason === "unanswered") {
        steps.push({ kind: "unknown", server: member.machine.name });
      } else if (handed.reason === "unasked") {
        steps.push({ kind: "unasked", server: member.machine.name, why: handed.message });
      } else {
        // A refused hand-off starts no pull, so no pull failure would ever say why this mirror skipped. A stale or mismatch
        // refusal is a newer run moving the copy since this one observed it, not the mirror skipping.
        if (handed.reason !== "stale" && handed.reason !== "mismatch") {
          yield* recordFailure(organizationId, volume.volumeId, member.machine.id, target.name, handed.message);
        }
        steps.push({ kind: "refused", mirror: named(member), message: handed.message });
      }
    }
    return yield* answer(reported, { kind: "synced", mirrors: steps });
  }).pipe(Effect.catch((error) => Effect.logWarning(`${volume.name}'s sync failed`, { organizationId, volumeId: volume.volumeId, error }).pipe(
    Effect.andThen(answer(reported, { kind: "failed" })),
  )));
});

/** Whether Volume `volumeId`'s sync lock was free, now held: false while another sync of it runs. */
const syncLock = Effect.fn("MirrorSync.lock")(function* (volumeId: string) {
  const [row] = yield* (yield* Database).drizzle.execute<{ held: boolean }>(
    sql`select pg_try_advisory_xact_lock(hashtext(${`volume-sync:${volumeId}`})) as held`, "objects");
  return row?.held === true;
});

/** Apart from staging's so a slow sync never queues a restore; two, so holders pin 3 of the pool's 10 connections and bodies keep 7. */
const syncHolders = Semaphore.makeUnsafe(2);

/**
 * One sync of a Volume at a time, and none waits: one started while another runs skips, so it never snapshots past a pull
 * the running one just handed off.
 */
export const syncMirrors = (organizationId: string, volume: SyncedVolume) =>
  whileLocked(syncHolders, syncLock(volume.volumeId), (held) => syncOnce(organizationId, volume, held)).pipe(Effect.flatMap(Option.match({
    onSome: Effect.succeed,
    onNone: () => answerFor(organizationId, volume)([], { kind: "running" }),
  })));
