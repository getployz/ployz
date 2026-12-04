import type { ContainerId, ExpectedCopy, MachineId, SlotRole, Snapshot, SnapshotGuid, VolumeCopy, WantedCopy } from "@ployz/sdk";
import { Effect, Option } from "effect";
import { NonRetriableError } from "inngest";
import { attemptLifecycle } from "#/modules/inngest/attempt-lifecycle";
import { inngestRunStatus, type PloyzInngest, type PloyzStepTools, qualifiedFunctionId, type StepTools } from "#/modules/inngest/client";
import { decodeInngestEnvelope } from "#/modules/inngest/envelope";
import { inngestFunctionFinishedEnvelopeSchema, inngestFunctionFinishedEventType } from "#/modules/inngest/events";
import { volumeRunRequested, volumeRunTaken } from "#/modules/volume-run/volume-run.events";
import { gigabytes } from "#/modules/config-store/store-volumes";
import { PATIENCE, PATIENCE_WAITS, waitsFor } from "#/modules/volume-run/patience";
import { type DeploymentsSeen, gb, gbAtLeast, type ResizePhase, type ResizeStep, type SizeDirection, type SizeOutcome, undoOnRefusal } from "#/modules/volume-run/resize";
import { type RecordAnswer, recordVolumeSize, resizeCopy } from "#/modules/volume-run/volume-size.server";
import { fenceTaken } from "#/modules/volume-run/volume-run.deploy.server";
import { alreadyOn, committedWriter, epochOf, expectOf, forgetExpect, type ForwardRelease, holdingNewest, keptMessage, newestGuid, observedEpoch, type Planned, planForwardRelease, planFromCopies, type Refusal, releaseKept, releaseUnasked, ROLE_NOUN, stillConfirmed, unconfirmedDelete, withdrawnMessage } from "#/modules/volume-run/plan";
import { type AnsweredMember, copyName, type MachineRef, type Member, type ReleasePlan } from "#/modules/volume-run/volume-run";
import { claimVolumeRun, closeStaleVolumeRuns, closeVolumeRun, endRun, failAndRelease, failRun, laneTarget, noteRun, pinDestination, recordRestarted, refuseRun, releaseChangedMessage, runDeploymentsSeen, type RunContext, takeEpoch } from "#/modules/volume-run/volume-run.rows.server";
import { cleanOrphans, organizationsWithMachines } from "#/modules/volume-run/volume-run.orphans.server";
import { commitAndStart, type CopyAnswer, copyImage, DRAIN_MS, findHolder, findKept, type Holder, inspectCopy, observeMembers, observeReachable, removeContainer, removeKept, seedFailureMessage, sendSwitch, setVolumeCopy, startRefusal, SwitchAttemptError } from "#/modules/volume-run/volume-run.cluster.server";
import { type EffectRunner, runInngestEffect } from "#/modules/inngest/run.server";
import { formatDuration } from "#/utils/relative-time";
import type { AppServices } from "#/server/runtime.server";
import { eventData } from "#/modules/inngest/define-event";

export const RUN_VOLUME_FUNCTION_ID = "run-volume";
// A Volume written faster than it ships never converges, so the rounds are capped.
export const MAX_ROUNDS = 3;
// Docker decides how long a Container step takes; 120 checks five seconds apart wait out ten minutes of it.
const BUSY_WAIT = "5s";
const BUSY_CHECKS = 120;

type PhaseOf<K> = Extract<Extract<Planned, { ok: true }>["phase"], { kind: K }>;
type RunSteps = {
  readonly step: StepTools<"run" | "sleep" | "sleepUntil">;
  readonly runEffect: EffectRunner;
  readonly run: RunContext;
  readonly runId: string;
  readonly attempt: number;
};

export async function runVolume(
  { event, step, runId, attempt }: { event: { data: unknown }; step: StepTools<"run" | "sleep" | "sleepUntil">; runId: string; attempt: number },
  runEffect: EffectRunner,
) {
  const decoded = eventData(volumeRunRequested)(event);
  if (Option.isNone(decoded)) return { skipped: "invalid" as const };
  const request = decoded.value;
  const claim = await step.run("00-claim", () => runEffect(claimVolumeRun(request, runId)));
  if (claim.kind === "settled") return { runId: request.runId, settled: claim.state };
  const run: RunContext = claim.run;

  if (request.took !== undefined) await step.run("01-fence", () => runEffect(fenceTaken(run, runId)));
  const steps: RunSteps = { step, runEffect, run, runId, attempt };
  if (run.kind === "release" && run.phase === "committed" && run.current !== null) return finishRelease(steps, run.current, run.args.plan);
  if (run.kind === "release" && run.args.plan?.forward !== undefined) {
    return fail(steps, "01-changed", releaseChangedMessage(run.volumeName));
  }
  // A resize reads the Deployments before it asks the Servers, so its record of a Volume no Server holds can name them.
  const deployments = run.kind === "resize" ? await step.run("01-deployments", () => runEffect(runDeploymentsSeen(run, runId))) : null;
  const observed = run.kind === "release" ? await observeRelease(steps) : await step.run("01-observe", () => runEffect(observeMembers(run, runId)));
  const members = observed.filter((member) => !spared(run, member));
  const unasked = observed.filter((member) => spared(run, member)).map((member) => member.machine);
  if (run.kind === "deploy") throw new NonRetriableError(`run ${run.id} is a Deploy's lane, not a volume run`);
  const unconfirmed = unconfirmedDelete(run);
  if (unconfirmed !== null) {
    await step.run("02-refuse", () => runEffect(refuseRun(run, runId, unconfirmed)));
    return { runId: run.id, refused: unconfirmed };
  }
  const plan = planFromCopies(run.kind === "resize" && deployments !== null ? { ...run, deployments } : run, members);
  if (!plan.ok) {
    await step.run("02-refuse", () => runEffect(refuseRun(run, runId, plan.refusal)));
    return { runId: run.id, refused: plan.refusal };
  }
  const { phase } = plan;
  // A Move admitted before moves recorded their Server's id names it only by name; once it resolved, it pins the id.
  if (run.kind === "move" && run.args.machine === undefined && (phase.kind === "move" || phase.kind === "landed")) {
    const machine = phase.target.machine.id;
    await step.run("02-pin", () => runEffect(pinDestination(run, runId, machine)));
  }
  if (phase.kind === "resize" && phase.unheld !== undefined) return resizeUnheld(steps, deployments);
  if (phase.kind === "seed") return seedVolume(steps, phase);
  if (phase.kind === "delete_mirror") return deleteMirror(steps, phase);
  if (phase.kind === "landed") return landVolume(steps, phase);
  if (phase.kind === "resize") return resizeVolume(steps, phase);
  // A plain sync row only demotes a primary that came back; with one primary, the rowless mirror sync refreshes the mirror.
  if (phase.kind === "sync" && !phase.full) {
    await finish(steps, "02-finish", `${run.volumeName} has one primary to keep`);
    return { runId: run.id, rounds: 0 };
  }
  const { epoch } = await step.run("02-epoch", () => runEffect(takeEpoch(run, runId, observedEpoch(members))));
  switch (phase.kind) {
    case "restore":
      return restoreVolume(steps, phase, epoch);
    case "demote":
      return demoteVolume(steps, phase, epoch);
    case "release":
      return releaseVolume(steps, phase, epoch, unasked);
    case "move":
      return moveVolume(steps, phase, epoch);
    case "mirror":
    case "sync":
      return mirrorVolume(steps, phase, epoch);
  }
}

/**
 * A release plans only once every Server answered, since a silent one may hold a copy it would have to forget. A
 * partition that stopped the Move often still holds when its release starts, so it waits as a forward release does,
 * flooring each answer, and plans what it last saw once the waits run out.
 */
async function observeRelease(steps: RunSteps): Promise<Member[]> {
  const { step, runEffect, run, runId } = steps;
  for (let check = 0; ; check += 1) {
    const observed: Member[] = await step.run(check === 0 ? "01-observe" : `01-observe-${check}`, () => runEffect(observeMembers(run, runId)));
    const members = await floor(steps, observed, check);
    const silent = members.filter((member) => !member.answered && !spared(run, member));
    const wait = FORWARD_WAITS[check];
    if (silent.length === 0 || silent.some((member) => member.lack !== undefined) || wait === undefined) return members;
    const servers = silent.map((member) => member.machine.name).join(" and ");
    await step.run(`01-note-${check}`, () => runEffect(noteRun(run, runId, `waiting for ${servers} to answer (check ${check + 1} of ${FORWARD_WAITS.length})`)));
    await step.sleep(`01-wait-${check}`, `${wait}s`);
  }
}

/**
 * The silent destination of the uncommitted Move a release ends. That Move never told it to start, so it holds at most a
 * slot, and the release goes back without it; one last seen holding a root is waited for as any other.
 */
const spared = (run: RunContext, member: Member): member is Exclude<Member, AnsweredMember> =>
  run.kind === "release" && !member.answered && member.lack === undefined && member.lastRoot !== true
  && run.args.destination === member.machine.id;

/**
 * A release raises every copy's floor to its own gen before it plans, so the run it took over can switch nothing more.
 * Each reply is the copy as it settled: a cut caught before its flip is still the root, one past it is the slot.
 */
async function floor({ step, runEffect, run, runId }: RunSteps, members: readonly Member[], check: number): Promise<Member[]> {
  const floored: Member[] = [];
  for (const member of members) {
    // An empty Machine with the floor is floored too, so the taken run's late Mirror cannot make a copy there. One
    // without the floor needs none: observeVolumeMembers reads a floorless destination as lacking, so a run toward it
    // was refused when it planned and has no late Mirror to land.
    if (!member.answered || member.floorless) {
      floored.push(member);
      continue;
    }
    const answer = await step.run(check === 0 ? `01-floor-${member.machine.name}` : `01-floor-${check}-${member.machine.name}`, () => runEffect(setVolumeCopy(run, runId, member.machine, expectOf(member.view.copy), { kind: "floor" })));
    floored.push({ ...member, view: { ...member.view, copy: answer.copy } });
  }
  return floored;
}

const fail = ({ step, runEffect, run, runId }: RunSteps, id: string, message: string): Promise<never> =>
  step.run(id, () => runEffect(failRun(run, runId, message))).then(() => {
    throw new NonRetriableError(message);
  });

/** A newer run fenced this one: it already ended its row if it still owned it, so it touches nothing more. */
class Stale extends NonRetriableError {}

/** A failure past the rounds ends the run and releases what it left in flight; a Stale run has nothing left to release. */
const release = ({ step, runEffect, run, runId }: RunSteps, id: string, error: Error, destination?: MachineId): Promise<never> => {
  if (error instanceof Stale) return Promise.reject(error);
  return step.run(id, () => runEffect(failAndRelease(run, runId, error.message, destination))).then(() => {
    throw new NonRetriableError(error.message);
  });
};

const stopped = (steps: RunSteps, id: string, error: Error): Promise<never> =>
  error instanceof Stale ? Promise.reject(error) : fail(steps, id, error.message);

const finish = ({ step, runEffect, run, runId }: RunSteps, id: string, message: string | null = null) =>
  step.run(id, () => runEffect(endRun(run, runId, "done", message)));

/**
 * A finished run's message: its parts in order, or null when it has none. A remove step taken before it returned the
 * Containers that stay replays its output as null.
 */
const doneMessage = (...parts: ReadonlyArray<string | readonly string[] | null>) => {
  const kept = parts.flatMap((part) => part ?? []);
  return kept.length === 0 ? null : kept.join("; ");
};

/**
 * One SetVolumeCopy. A Machine answers Busy while a Container step or another switch holds the Volume, so the run
 * sleeps and asks again with the same request, which spends no retry. `at` is when the Machine answered, in ms. A
 * retried attempt's answer has `lateAt` instead: the attempt before may have made the change and lost the answer, so
 * the change may have been made before it. Older versions of this function read only `at`, so a late time must not
 * use that name in case one replays this step after a rollback.
 */
async function settle({ step, runEffect, run, runId, attempt }: RunSteps, id: string, ask: Effect.Effect<CopyAnswer, Error, AppServices>, still: string) {
  for (let check = 0; check < BUSY_CHECKS; check += 1) {
    if (check > 0) await step.sleep(`${id}-wait-${check}`, BUSY_WAIT);
    const answer: CopyAnswer & { readonly at?: number; readonly lateAt?: number } = await step.run(check === 0 ? id : `${id}-${check}`, () =>
      runEffect(ask).then((answered) => (attempt === 0 ? { ...answered, at: Date.now() } : { ...answered, lateAt: Date.now() })));
    if (!answer.ok && answer.reason === "stale") {
      await step.run(`${id}-stale`, () => runEffect(endRun(run, runId, "failed", answer.message)));
      throw new Stale(answer.message);
    }
    // The first send of the step's first attempt: no earlier ask of this step can have acted for it.
    if (answer.ok || answer.reason !== "busy") return { ...answer, first: check === 0 && answer.at !== undefined };
  }
  throw new NonRetriableError(`${still} after ${BUSY_CHECKS} checks`);
}

const setCopy = (steps: RunSteps, id: string, machine: MachineRef, expect: ExpectedCopy, want: WantedCopy, still: string, adds?: SnapshotGuid) =>
  settle(steps, id, setVolumeCopy(steps.run, steps.runId, machine, expect, want, adds), still);

/** A step whose refusal ends what the run is doing; the caller decides whether that fails the run or releases it. */
async function mustSet(steps: RunSteps, id: string, machine: MachineRef, expect: ExpectedCopy, want: WantedCopy, still: string) {
  const answer = await setCopy(steps, id, machine, expect, want, still);
  if (!answer.ok) throw new NonRetriableError(answer.message);
  return answer.copy;
}

/** A slot holding a snapshot: what a release after the cut expects of A, the slot keeping the stopped Container. */
type SlotAt = Extract<VolumeCopy, { kind: "slot" }> & { readonly newest: Snapshot };

const slotAt = (copy: VolumeCopy | null): SlotAt | null =>
  copy?.kind === "slot" && copy.newest !== null ? { ...copy, newest: copy.newest } : null;

/** An old copy already at `target` still takes the ask, which makes it the mirror on its Machine. */
const pulled = (copy: VolumeCopy | null, target: Snapshot) =>
  copy?.kind === "slot" && copy.pull === null && copy.newest?.guid === target.guid && copy.role !== "old_copy";

const MAX_DRIFTS = 3;

async function askPullFollowingDrift(steps: RunSteps, id: string, B: MachineRef, copy: VolumeCopy | null, want: WantedCopy, still: string, adds: SnapshotGuid | undefined) {
  let expect = expectOf(copy);
  for (let drift = 0; ; drift += 1) {
    const answer = await setCopy(steps, drift === 0 ? id : `${id}-drift-${drift}`, B, expect, want, still, adds);
    if (answer.ok) return answer.copy;
    if (answer.reason !== "mismatch" || answer.copy?.kind !== "slot" || drift === MAX_DRIFTS) throw new NonRetriableError(answer.message);
    expect = expectOf(answer.copy);
  }
}

/**
 * B pulls `target` from A and the run asks again until the pull lands. Every check resends the same request: it finishes
 * a landed pull, leaves a running one alone, and resumes one a restart of B stopped. `adds` is A's newest before it took
 * `target`, which a pull onto a slot at that snapshot adds to.
 */
async function pull(steps: RunSteps, prefix: string, ctx: {
  readonly B: MachineRef; readonly copy: VolumeCopy | null; readonly from: string; readonly target: Snapshot; readonly adds: SnapshotGuid | undefined;
}) {
  const { step, run } = steps;
  const { B, target, adds } = ctx;
  const slot = copyName(run.volumeName, B.name);
  const want: WantedCopy = { kind: "mirror", from: ctx.from, target: target.name, drain: DRAIN_MS };
  const still = `${slot} is still busy`;
  let copy = await askPullFollowingDrift(steps, `${prefix}-pull`, B, ctx.copy, want, still, adds);
  for (let check = 0; ; check += 1) {
    if (pulled(copy, target)) return copy;
    const failure = copy?.kind === "slot" ? copy.pull?.failure ?? null : null;
    if (failure !== null) throw new NonRetriableError(`${slot} could not receive ${target.name}: ${failure}`);
    const wait = PATIENCE_WAITS[check];
    if (wait === undefined) throw new NonRetriableError(`${slot} has not finished ${target.name} after ${PATIENCE}`);
    // A landed pull still verifying keeps `pull` set, so only an idle copy skips the wait.
    const idle = copy?.kind === "slot" && copy.pull === null;
    // Ids apart from the 5 s checks' `-wait-`/`-repull-`, so a run they started replays none of them into this schedule.
    if (!idle) await step.sleep(`${prefix}-backoff-${check}`, `${wait}s`);
    copy = await askPullFollowingDrift(steps, `${prefix}-ask-${check}`, B, copy, want, still, adds);
  }
}

/**
 * Warm rounds: A snapshots `w-<epoch>-<round>` and B pulls it, until B already holds A's newest or the rounds run out.
 * A takes no snapshot when nothing was written, so its newest is then what B pulls. Returns A's newest too, which the
 * Move's final pull adds to.
 */
async function runRounds(steps: RunSteps, ctx: { readonly A: AnsweredMember; readonly B: MachineRef; readonly copy: VolumeCopy | null; readonly epoch: number }) {
  const { A, B, epoch } = ctx;
  let copy = ctx.copy;
  let newest = newestGuid(A.view.copy) ?? undefined;
  for (let round = 0; round < MAX_ROUNDS; round += 1) {
    const prefix = `03-r${round}`;
    const warmed = await mustSet(steps, `${prefix}-snapshot`, A.machine, { kind: "writer", epoch: epochOf(A) }, {
      kind: "snapshot",
      name: `w-${epoch}-${round}`,
    }, `${A.machine.name} is still busy with ${steps.run.volumeName}`);
    const target = warmed?.newest ?? null;
    if (target === null) throw new NonRetriableError(`${steps.run.volumeName}'s writer on ${A.machine.name} made no snapshot`);
    if (pulled(copy, target)) return { rounds: round, copy, newest: target.guid };
    copy = await pull(steps, prefix, { B, copy, from: A.address, target, adds: newest });
    newest = target.guid;
  }
  return { rounds: MAX_ROUNDS, copy, newest };
}

/** A full sync forgets the Mirror's copy first, then has the Writer drop its run snapshots. */
async function mirrorVolume(steps: RunSteps, phase: PhaseOf<"mirror"> | PhaseOf<"sync">, epoch: number) {
  const { run } = steps;
  const A = phase.writer;
  const target = phase.kind === "mirror" ? phase.target : phase.mirror;
  const B = target.machine;
  let copy = target.view.copy;
  try {
    if (phase.kind === "sync") {
      // A bare Forget: the Mirror's Server keeps a copy that may hold writes no other Server has, and `askCopy` sends it
      // only to a Server that says it does.
      await mustSet(steps, "03-reset-forget-mirror", B, expectOf(copy), { kind: "forget" }, `${B.name} is still busy with ${run.volumeName}`);
      await mustSet(steps, "03-reset-forget-writer", A.machine, { kind: "writer", epoch: epochOf(A) }, { kind: "forget" }, `${A.machine.name} is still busy with ${run.volumeName}`);
      copy = null;
    }
    const { rounds } = await runRounds(steps, { A, B, copy, epoch });
    await finish(steps, "05-finish");
    return { runId: run.id, rounds };
  } catch (error) {
    return stopped(steps, "05-failed", error instanceof Error ? error : new Error(String(error)));
  }
}

/**
 * Each slot is forgotten first. Only once every slot is gone does the Writer drop its run snapshots, so a slot that
 * refuses leaves the Writer as it was. A Writer that doesn't answer fails nothing: the run's message names it. Only a
 * copy someone confirmed is discarded, named as they saw it; its Server keeps any other copy that may hold writes no
 * other Server has.
 */
async function deleteMirror(steps: RunSteps, phase: PhaseOf<"delete_mirror">) {
  const { run, runId } = steps;
  const behind: string[] = [];
  try {
    for (const slot of phase.destroy) {
      const confirmed = stillConfirmed(slot, phase.confirmed);
      const expect = forgetExpect(slot, phase.role, confirmed);
      const want: WantedCopy = confirmed === undefined ? { kind: "forget" } : { kind: "forget", discard: true };
      const answer = await setCopy(steps, `03-forget-${slot.machine.name}`, slot.machine, expect, want, `${slot.machine.name} is still busy with ${run.volumeName}`);
      if (answer.ok) continue;
      const { role } = phase;
      const reroled = role !== null && answer.reason === "mismatch" && answer.copy?.kind === "slot" && answer.copy.role !== role;
      throw new NonRetriableError(reroled
        ? `${copyName(run.volumeName, slot.machine.name)} is no longer ${ROLE_NOUN[role]}, so nothing was deleted`
        : answer.message);
    }
    const writer = phase.forget;
    if (writer !== null) {
      // The slots are gone, so a Writer that refuses or never answers is named as behind rather than failing a removal
      // that already happened.
      for (const slot of phase.destroy) {
        const withdraw = setVolumeCopy(run, runId, writer.machine, { kind: "writer", epoch: epochOf(writer) }, { kind: "forget" }).pipe(
          Effect.catchIf((error) => error instanceof SwitchAttemptError, (error) =>
            Effect.succeed<CopyAnswer>({ ok: false, reason: "unanswered", copy: null, message: error.message })),
        );
        const answer = await settle(steps, `04-forget-${slot.machine.name}`, withdraw, `${writer.machine.name} is still busy with ${run.volumeName}`);
        if (!answer.ok && !behind.includes(answer.message)) behind.push(answer.message);
      }
    }
  } catch (error) {
    return stopped(steps, "05-failed", error instanceof Error ? error : new Error(String(error)));
  }
  const withdrawn = withdrawnMessage(run.volumeName, phase.destroy.map((slot) => slot.machine.name), phase.forget?.machine.name, behind);
  await finish(steps, "05-finish", phase.kept.length === 0 ? withdrawn : `${withdrawn}; ${keptMessage(run.volumeName, phase.kept)}`);
  return { runId: run.id, destroyed: phase.destroy.map((slot) => slot.machine.name) };
}

const SIZING = { grow: "Growing", shrink: "Shrinking", settle: "Setting" } satisfies Record<SizeDirection, string>;

/**
 * What the run says when the Store refused its record. A grow records after every copy holds the size; a shrink
 * records before any Machine is asked, so no copy changed.
 */
const unrecorded = (name: string, phase: ResizePhase, on: string) =>
  phase.direction === "grow" ? `${name} grew to ${gb(phase.to)} on ${on}, but` : `${name} stays ${gb(phase.from)} on ${on}, because`;

const names = (machines: readonly MachineRef[]) => machines.map((machine) => machine.name).join(", ");

/**
 * A resize walks the planner's steps in order and takes no epoch: SetVolumeSize is unfenced. A grow is safe because
 * it never lowers a bound. A shrink is safe because the Store records the smaller size before any Machine lowers, so
 * whenever the run dies every live bound is at or above the Store's size. A refusal ends the run failed, naming the
 * Server, and undoes the record only while no copy holds the size yet, so the Store never says more than every copy holds.
 */
async function resizeVolume(steps: RunSteps, phase: ResizePhase, again = false): Promise<{ readonly runId: string; readonly resized?: number; readonly refused?: Refusal }> {
  const { step, runEffect, run, runId } = steps;
  // A second look after a Deploy came since takes step ids of its own, so a replay returns each look's own answers.
  const id = (name: string) => (again ? `again-${name}` : name);
  const sets = phase.steps.flatMap((each) => (each.kind === "set" ? [each.member.machine] : []));
  const done: ("recorded" | "held")[] = [];
  for (const [index, each] of phase.steps.entries()) {
    if (each.kind === "record") {
      // Built inside the step that sends it: a step another Cloud version replays never carries a record it can't read.
      const recorded: RecordAnswer = await step.run(id(`03-${index}-record`), () => runEffect(recordVolumeSize(run, runId, { from: phase.from, to: phase.to, unheld: phase.unheld })));
      if (!recorded.ok && recorded.reason === "deployed_since" && !again) return resizeAgain(steps);
      if (!recorded.ok && phase.unheld !== undefined) return fail(steps, id("05-failed"), `${run.volumeName} stays ${gb(phase.from)}, because ${recorded.message}`);
      if (!recorded.ok) return fail(steps, id("05-failed"), `${unrecorded(run.volumeName, phase, names(sets))} ${recorded.message}`);
      done.push("recorded");
      continue;
    }
    const { machine } = each.member;
    await step.run(id(`03-${index}-note`), () => runEffect(noteRun(run, runId, `${SIZING[phase.direction]} ${run.volumeName} to ${gb(phase.to)} on ${machine.name}`)));
    const outcome = await sizeSettle(steps, id(`03-${index}-size-${machine.id}`), each, phase);
    if (outcome.kind === "refused") {
      let recorded = done.includes("recorded");
      if (undoOnRefusal(done)) {
        const undone: RecordAnswer = await step.run(id("04-unrecord"), () => runEffect(recordVolumeSize(run, runId, { from: phase.to, to: phase.from })));
        recorded = !undone.ok;
      }
      return fail(steps, id("05-failed"), refusedMessage(run.volumeName, phase, sets, each, outcome, recorded));
    }
    done.push("held");
  }
  const said = phase.unheld === undefined
    ? `${run.volumeName} is ${gb(phase.to)} on ${names(sets)}`
    : `No Server holds ${run.volumeName} yet; the next deploy creates it at ${gb(phase.to)}`;
  await finish(steps, id("05-finish"), said);
  return { runId: run.id, resized: phase.to };
}

/**
 * A resize that found no copy looks at the Servers once more before it records, after `deployments`, the read in
 * `01-deployments`: that read must come first, and an `01-observe` an older Cloud memoized before `01-deployments`
 * existed may predate it.
 * Whatever this look finds is the plan, a copy a Deploy made since included.
 */
async function resizeUnheld(steps: RunSteps, deployments: DeploymentsSeen | null) {
  const { step, runEffect, run, runId } = steps;
  if (run.kind !== "resize") throw new NonRetriableError(`run ${run.id} is a ${run.kind}, not a resize`);
  const members = await step.run("01-unheld-observe", () => runEffect(observeMembers(run, runId)));
  const plan = planFromCopies(deployments === null ? run : { ...run, deployments }, members);
  if (!plan.ok) {
    await step.run("02-unheld-refuse", () => runEffect(refuseRun(run, runId, plan.refusal)));
    return { runId: run.id, refused: plan.refusal };
  }
  if (plan.phase.kind !== "resize") throw new NonRetriableError(`a resize planned ${plan.phase.kind}`);
  return resizeVolume(steps, plan.phase);
}

/**
 * The resize again, once, after the Store refused a record of a Volume no Server held because a Deployment came since
 * the run looked: that Deploy may have created the copy at the old size, so the run reads the Deployments and the
 * copies afresh. Finding the copy, it resizes it as any resize does.
 */
async function resizeAgain(steps: RunSteps) {
  const { step, runEffect, run, runId } = steps;
  if (run.kind !== "resize") throw new NonRetriableError(`run ${run.id} is a ${run.kind}, not a resize`);
  const deployments = await step.run("again-01-deployments", () => runEffect(runDeploymentsSeen(run, runId)));
  const members = await step.run("again-01-observe", () => runEffect(observeMembers(run, runId)));
  const plan = planFromCopies(deployments === null ? run : { ...run, deployments }, members);
  if (!plan.ok) {
    await step.run("again-02-refuse", () => runEffect(refuseRun(run, runId, plan.refusal)));
    return { runId: run.id, refused: plan.refusal };
  }
  if (plan.phase.kind !== "resize") throw new NonRetriableError(`a resize planned ${plan.phase.kind}`);
  return resizeVolume(steps, plan.phase, true);
}

/**
 * One holder's SetVolumeSize, asked again with the same request while the Machine answers `switching`, as `settle`
 * does on `busy`: the request spends no retry.
 */
async function sizeSettle({ step, runEffect, run, runId }: RunSteps, id: string, set: Extract<ResizeStep, { kind: "set" }>, phase: ResizePhase) {
  const { machine } = set.member;
  for (let check = 0; check < BUSY_CHECKS; check += 1) {
    if (check > 0) await step.sleep(`${id}-wait-${check}`, BUSY_WAIT);
    const outcome: SizeOutcome = await step.run(check === 0 ? id : `${id}-${check}`, () => runEffect(resizeCopy(run, runId, machine, phase.to, phase.direction)));
    if (outcome.kind !== "retry") return outcome;
  }
  const kept: SizeOutcome = { kind: "refused", reason: "read_only", message: `${machine.name} kept ${run.volumeName} read-only for ${BUSY_CHECKS} checks`, boundBytes: null, capacity: null, floorBytes: null };
  return kept;
}

/**
 * The refusal, then what the Store says, which copies already hold the size and which were not asked, then what to
 * do: "db-1 has no room to grow data to 20 GB. data stays 10 GB. db-2, db-3 already hold 20 GB;
 * db-4 was not asked. Free space on db-1, then run ployz volume set data --size 20 again." A copy below its floor
 * names the floor while the Store still holds the old size: "Shrink data to at least 12 GB instead, or free space
 * in it on db-1, then run ployz volume set data --size 10 again." Once it holds the new one, the same size again
 * settles the copies, and a mirror's data follows its primary only after a sync: "Free space in data, run ployz
 * volume sync data so db-2's copy follows, then run ployz volume set data --size 10 again."
 */
function refusedMessage(
  name: string,
  phase: ResizePhase,
  sets: readonly MachineRef[],
  refused: Extract<ResizeStep, { kind: "set" }>,
  outcome: Extract<SizeOutcome, { kind: "refused" }>,
  recorded: boolean,
) {
  const refusedBy = refused.member.machine;
  const holdsSize = recorded || phase.direction === "settle";
  const at = sets.findIndex((machine) => machine.id === refusedBy.id);
  const hold = sets.slice(0, at);
  const unasked = sets.slice(at + 1);
  const copies = [
    ...(hold.length > 0 ? [`${names(hold)} already ${hold.length === 1 ? "holds" : "hold"} ${gb(phase.to)}`] : []),
    ...(unasked.length > 0 ? [`${names(unasked)} ${unasked.length === 1 ? "was" : "were"} not asked`] : []),
  ];
  const again = `run ployz volume set ${name} --size ${gigabytes(phase.to)} again`;
  const advice = () => {
    if (outcome.reason === "no_capacity") return `Free space on ${refusedBy.name}, then ${again}.`;
    if (outcome.reason !== "below_floor" || outcome.floorBytes === null) return `Run ${again.slice("run ".length)}.`;
    if (!holdsSize) return `Shrink ${name} to at least ${gbAtLeast(outcome.floorBytes)} instead, or free space in it on ${refusedBy.name}, then ${again}.`;
    if (refused.role === "mirror") return `Free space in ${name}, run ployz volume sync ${name} so ${refusedBy.name}'s copy follows, then ${again}.`;
    return `Free space in ${name} on ${refusedBy.name}, then ${again}.`;
  };
  return [
    `${outcome.message}.`,
    holdsSize ? `${name} is ${gb(phase.to)}.` : `${name} stays ${gb(phase.from)}.`,
    ...(copies.length > 0 ? [`${copies.join("; ")}.`] : []),
    advice(),
  ].join(" ");
}

/** Restore makes the one copy left the writer; it starts no Container, so the next Deploy runs the Service on it. */
async function restoreVolume(steps: RunSteps, phase: PhaseOf<"restore">, epoch: number) {
  const { run } = steps;
  const source = phase.from;
  const from = source.machine;
  const copy = source.view.copy;
  const at = copy?.newest ?? null;
  if (copy === null || at === null) return fail(steps, "03-failed", `${copyName(run.volumeName, from.name)} holds no snapshot to restore`);
  const keep = copy.kind === "root" ? copy.epoch : epoch;
  try {
    await mustSet(steps, "03-restore", from, expectOf(copy), { kind: "writer", at: at.guid, epoch: keep, start: null }, `${from.name} is still busy with ${run.volumeName}`);
  } catch (error) {
    return stopped(steps, "03-failed", error instanceof Error ? error : new Error(String(error)));
  }
  const lostAfter = phase.lostAfter;
  const message = lostAfter === null
    ? `${run.volumeName} restored on ${from.name}`
    : `${run.volumeName} restored on ${from.name} from ${new Date(lostAfter.created_unix_seconds * 1000).toISOString()}; writes after that time are lost`;
  await finish(steps, "04-finish", message);
  return { runId: run.id, restored: from.name };
}

/** An old copy takes writes no other copy will see, so the run seals it before anything else and asks for a rerun. */
async function demoteVolume(steps: RunSteps, phase: PhaseOf<"demote">, epoch: number) {
  const { run } = steps;
  const old = phase.old.machine;
  try {
    await mustSet(steps, "03-demote", old, { kind: "writer", epoch: epochOf(phase.old) }, {
      kind: "mirror",
      from: null,
      target: `f-${epoch}`,
      drain: DRAIN_MS,
    }, `${old.name} is still stopping ${run.volumeName}'s Service`);
  } catch (error) {
    return stopped(steps, "03-failed", error instanceof Error ? error : new Error(String(error)));
  }
  const message = `${copyName(run.volumeName, old.name)} was older than ${copyName(run.volumeName, phase.writer.machine.name)} and is now read-only; `
    + `writes to it since ${phase.writer.machine.name} took over are lost. Run this again`;
  await steps.step.run("04-finish", () => steps.runEffect(endRun(run, steps.runId, "failed", message)));
  return { runId: run.id, demoted: old.name };
}

/**
 * Release ends whatever a Move left in flight before its commit. A cut that stopped on a read-only root starts its
 * Container again; a writer whose Move reached B drops the Container A kept; with only slots left, the one keeping the
 * cut's Container becomes the writer again once every other copy at its snapshot is gone, so a start B was sent earlier
 * refuses on its expect.
 */
async function releaseVolume(steps: RunSteps, phase: PhaseOf<"release">, epoch: number, unasked: readonly MachineRef[]) {
  const { run } = steps;
  const { from } = phase;
  const silent = unasked.map((machine) => releaseUnasked(run.volumeName, machine.name, undefined, `${machine.name} didn't answer`));
  const kept = async (id: string, machines: readonly MachineRef[]) =>
    steps.step.run(id, () => steps.runEffect(findKept(run, steps.runId, machines)));
  // A refusal leaves the copy as it was. An error the Server answered past its planner is a start that failed after
  // the promote, so the Server holds the writer and starts the Service only from a Deploy someone approves again, as
  // when its approval was revoked. A request no answer came back for may never have reached it, so A is read first.
  const restart = async (id: string, machine: MachineRef, expect: ExpectedCopy, want: WantedCopy) => {
    const ask = setVolumeCopy(run, steps.runId, machine, expect, want).pipe(
      Effect.catchIf((error) => error instanceof SwitchAttemptError && error.reach === "answered" && error.reason === null, (error) =>
        Effect.succeed<CopyAnswer>({ ok: false, reason: "refused", copy: null, message: error.message })),
    );
    let answer: CopyAnswer;
    try {
      answer = await settle(steps, id, ask, `${machine.name} is still starting ${run.volumeName}'s Service`);
    } catch (error) {
      // A step's last failure rejects with Inngest's StepError, an Error.
      if (error instanceof NonRetriableError || !(error instanceof Error)) throw error;
      const now = await steps.step.run(`${id}-inspect`, () => steps.runEffect(inspectCopy(run, steps.runId, machine).pipe(
        Effect.catchIf((failed) => failed instanceof SwitchAttemptError, () => Effect.succeed(undefined)),
      )));
      throw new NonRetriableError(unconfirmedRestart(run.volumeName, machine, now, epoch, error.message));
    }
    if (!answer.ok && answer.reason === "refused") {
      throw new NonRetriableError(`${machine.name} holds ${run.volumeName} again, but its Service didn't start there: ${answer.message}. Deploy it again to start it`);
    }
    return answer;
  };
  const resume = async (id: string, member: AnsweredMember, containerId: ContainerId | null) => {
    const copy = member.view.copy;
    const at = copy?.newest ?? null;
    if (copy?.kind !== "root" || at === null) return;
    const answer = await restart(id, member.machine, expectOf(copy), {
      kind: "writer",
      at: at.guid,
      epoch,
      start: containerId === null ? null : { kind: "kept", container_id: containerId },
    });
    if (!answer.ok) throw new NonRetriableError(answer.message);
    if (containerId !== null) await steps.step.run(`${id}-restarted`, () => steps.runEffect(recordRestarted(run, steps.runId, member.machine.id)));
  };
  try {
    if (from.kind === "cut" || from.kind === "writer") {
      const root = from.kind === "cut" ? from.root : from.writer;
      const holder = await kept("03-holder", [root.machine]);
      await resume("04-resume", root, holder?.containerId ?? null);
      const stays: Array<string | null> = [...silent];
      if (from.kind === "writer") {
        for (const slot of from.behind) {
          const old = await kept(`05-kept-${slot.machine.name}`, [slot.machine]);
          if (old !== null) stays.push(await steps.step.run(`05-remove-${slot.machine.name}`, () => steps.runEffect(removeContainer(run, steps.runId, slot.machine, old.containerId))));
        }
      }
      await finish(steps, "06-finish", doneMessage(...stays));
      return { runId: run.id, released: root.machine.name };
    }
    const source = await kept("03-holder", holdingNewest(from.slots).map((slot) => slot.machine));
    const owner = source === null ? undefined : from.slots.find((slot) => slot.machine.id === source.machine.id);
    const cut = slotAt(owner?.view.copy ?? null);
    if (source === null || owner === undefined || cut === null) {
      const held = from.slots.find((slot) => slotAt(slot.view.copy) !== null)?.machine.name ?? "<server>";
      return fail(steps, "03-no-source", `${run.volumeName} has no writer and no stopped Service on its copies; ployz volume restore ${run.volumeName} --from ${held}`);
    }
    const A = owner.machine;
    const at = cut.newest;
    const { plan } = from;
    const changed = () => new NonRetriableError(
      `${run.volumeName}'s copies changed since this release was planned; nothing was forgotten and ${run.volumeName}'s Service stays stopped on ${A.name}. `
        + `Run ployz volume release ${run.volumeName} again`,
    );
    if (plan !== undefined && !plan.sources.includes(A.id)) throw changed();
    const resumeA = (id: string) => restart(id, A, expectOf(cut), {
      kind: "writer",
      at: at.guid,
      epoch,
      start: { kind: "kept", container_id: source.containerId },
    });
    const doomed: Array<{ machine: MachineRef; expect: ExpectedCopy; role: SlotRole | undefined }> = [];
    for (const { machine } of from.slots.filter((slot) => slot !== owner)) {
      const now = await steps.step.run(`04-inspect-${machine.name}`, () => steps.runEffect(inspectCopy(run, steps.runId, machine)));
      if (now?.kind === "root") {
        throw new NonRetriableError(
          `${copyName(run.volumeName, machine.name)} ${now.readonly ? "is a read-only copy mid-cut" : `writes at a snapshot other than ${at.name}`}; `
            + `${run.volumeName}'s Service stays stopped on ${A.name}`,
        );
      }
      if (now?.kind === "slot" && now.newest?.guid === at.guid) doomed.push({ machine, expect: expectOf(now), role: now.role });
    }
    if (plan !== undefined && doomed.some(({ machine }) => !plan.forgets.includes(machine.id))) throw changed();
    // No one chose these deletes, so a Server keeps a copy that may hold writes no other Server has, and one whose
    // Ployz would delete it whatever it holds is not asked. The release restarts the Service all the same: its floors
    // already keep any older run from making that copy a writer.
    const stays: string[] = [...silent];
    for (const { machine, expect, role } of doomed) {
      let forgot: CopyAnswer;
      try {
        forgot = await setCopy(steps, `04-forget-${machine.name}`, machine, expect, { kind: "forget" }, `${machine.name} is still busy with ${run.volumeName}`);
      } catch (error) {
        // A step's last failure rejects with Inngest's StepError, an Error. The copy is a spare, so it stays and the
        // release still restarts the Service rather than leaving it stopped until the Server answers.
        if (error instanceof NonRetriableError || error instanceof Stale || !(error instanceof Error)) throw error;
        stays.push(releaseUnasked(run.volumeName, machine.name, role, error.message));
        continue;
      }
      if (!forgot.ok && forgot.reason !== "written_here" && forgot.reason !== "server_lacks") throw new NonRetriableError(forgot.message);
      if (!forgot.ok) stays.push(releaseKept(run.volumeName, machine.name, role, forgot.reason === "server_lacks"));
    }
    const resumed = await resumeA("05-resume");
    if (!resumed.ok) throw new NonRetriableError(resumed.message);
    await steps.step.run("05-restarted", () => steps.runEffect(recordRestarted(run, steps.runId, A.id)));
    await finish(steps, "06-finish", doneMessage(stays));
    return { runId: run.id, released: A.name };
  } catch (error) {
    return stopped(steps, "06-failed", error instanceof Error ? error : new Error(String(error)));
  }
}

/**
 * A release's restart of `machine` that got no answer, said from what `machine` holds now (`undefined` when it
 * didn't answer that either): a writer at the release's epoch took the promote, and whether its Service started is
 * unknown; anything else stays as it was.
 */
const unconfirmedRestart = (name: string, machine: MachineRef, now: VolumeCopy | null | undefined, epoch: number, failure: string) => {
  if (now?.kind === "root" && !now.readonly && now.epoch === epoch) {
    return `${machine.name} holds ${name} again, but didn't say whether its Service started: ${failure}. Deploy it again if it isn't running`;
  }
  const stays = now === undefined ? `${machine.name} didn't answer what it holds` : `${copyName(name, machine.name)} stays as it was`;
  return `${machine.name} didn't answer the restart of ${name}'s Service: ${failure}. ${stays}; run ployz volume release ${name} again`;
};

const FORWARD_WAITS = waitsFor(15 * 60);

/**
 * A release of a committed Move goes forward: B starts the Service at G, then the stopped Containers elsewhere go. It
 * waits for every Server to answer, since starting a slot B reads A's stopped Container, and fails once the waits run
 * out, leaving the commitment for the next release.
 */
async function finishRelease(steps: RunSteps, current: MachineId, plan: ReleasePlan | undefined) {
  const { step, runEffect, run, runId } = steps;
  for (let check = 0; ; check += 1) {
    const members = await step.run(check === 0 ? "01-observe" : `01-observe-${check}`, () => runEffect(observeReachable(run, runId)));
    const to = members?.find((member) => member.machine.id === current)?.machine
      ?? { id: current, name: (await step.run(check === 0 ? "02-target" : `02-target-${check}`, () => runEffect(laneTarget(run)))) ?? current };
    const forward = members === null ? null : planForwardRelease(run.volumeName, to, members);
    if (forward?.kind === "blocked") return fail(steps, "02-failed", forward.message);
    if (members === null || forward === null || forward.kind === "waiting") {
      const silent = forward?.kind === "waiting" ? forward.servers.map((machine) => machine.name).join(" and ") : "the Servers";
      const wait = FORWARD_WAITS[check];
      if (wait === undefined) {
        return fail(steps, "02-unanswered", `${silent} did not answer for 15m; ${run.volumeName} still finishes on ${to.name}; ployz volume release ${run.volumeName} tries again`);
      }
      await step.run(`01-note-${check}`, () => runEffect(noteRun(run, runId, `waiting for ${silent} to answer (check ${check + 1} of ${FORWARD_WAITS.length})`)));
      await step.sleep(`01-wait-${check}`, `${wait}s`);
      continue;
    }
    const removeOn = forward.removeOn.map((machine) => machine.id);
    const pinned = plan?.forward;
    if (plan !== undefined && (pinned?.to !== current || pinned.removeOn.length !== removeOn.length || removeOn.some((machine) => !pinned.removeOn.includes(machine)))) {
      return fail(steps, "02-failed", releaseChangedMessage(run.volumeName));
    }
    const { epoch } = await step.run("02-epoch", () => runEffect(takeEpoch(run, runId, observedEpoch(members))));
    return startForward(steps, forward, epoch);
  }
}

/** Once every Server answered: B starts the Service under the release's epoch, then the stopped Containers go. */
async function startForward(steps: RunSteps, forward: Extract<ForwardRelease, { kind: "ready" }>, epoch: number) {
  const { step, runEffect, run, runId } = steps;
  const { target, copy } = forward;
  let stays: readonly string[] | null;
  try {
    const started = await settle(steps, "03-start", commitAndStart(run, runId, {
      to: target.machine,
      from: null,
      expect: expectOf(copy),
      ...committedWriter(run, copy, epoch),
    }), `${target.machine.name} is still starting ${run.volumeName}'s Service`);
    if (!started.ok) throw new NonRetriableError(started.message);
    stays = await step.run("04-remove", () => runEffect(removeKept(run, runId, forward.removeOn)));
  } catch (error) {
    return stopped(steps, "05-failed", error instanceof Error ? error : new Error(String(error)));
  }
  await finish(steps, "05-finish", doneMessage(stays));
  return { runId: run.id, moved: target.machine.name };
}

/** B already writes at G, so the Move lacks only B's Service and A's kept Container gone; A is the slot keeping it. */
async function landVolume(steps: RunSteps, phase: PhaseOf<"landed">) {
  const { step, runEffect, run, runId } = steps;
  const source = await step.run("02-source", () => runEffect(findKept(run, runId, phase.behind.map((member) => member.machine))));
  const writer = source === null ? undefined : phase.behind.find((member) => member.machine.id === source.machine.id);
  if (writer === undefined) {
    const refusal = alreadyOn(run.volumeName, phase.target.machine.name);
    await step.run("02-refuse", () => runEffect(refuseRun(run, runId, refusal)));
    return { runId: run.id, refused: refusal };
  }
  return moveVolume(steps, { kind: "move", writer, target: phase.target, start: "start" }, epochOf(phase.target));
}

/**
 * Why a drain's move must not take `holder`: the drain pinned another Server or Container, or that Container no longer
 * runs. Null for a move nobody pinned.
 */
function holderSwapped(run: RunContext, A: MachineRef, holder: Holder): string | null {
  if (run.kind !== "move" || run.args.holder === undefined) return null;
  const pinned = run.args.holder;
  const service = holder.redactedSpec.name;
  if (pinned.machine !== A.id) return `${run.volumeName}'s writer is no longer on the server the drain moved it from`;
  if (pinned.container !== holder.containerId) return `${service} was replaced on ${A.name} after the drain chose it, so ${run.volumeName} stays there`;
  if (holder.running === false) return `${service} stopped on ${A.name} after the drain chose it, so ${run.volumeName} stays there`;
  return null;
}

/**
 * Why a cut that stopped nothing ends the Move with A's Service as it was, or null when the cut may have stopped it:
 * its holder no longer runs, which A answers only for a cut it never made, or another Container runs beside it, on
 * this step's first send, before any earlier send could have stopped the holder. A Release would restart a Service
 * its operator stopped, so neither queues one.
 */
const untouchedCut = (answer: Awaited<ReturnType<typeof settle>>, service: string, A: MachineRef, name: string) => {
  if (answer.ok) return null;
  if (answer.reason === "stopped") return `${service} stopped on ${A.name} after the drain chose it, so ${name} stays there`;
  if (answer.reason === "held" && answer.first) return answer.message;
  return null;
};

/**
 * A Move: warm rounds, the image, the cut on A, B's pull of the cut's snapshot G, then the commit that starts B, and
 * A's stopped Container removed. Past the rounds a failure releases: back to A before the commit, forward to B after.
 */
async function moveVolume(steps: RunSteps, phase: PhaseOf<"move">, epoch: number) {
  const { step, runEffect, run, runId } = steps;
  const A = phase.writer.machine;
  const B = phase.target.machine;
  const name = run.volumeName;
  let source = phase.writer.view.copy;
  let copy = phase.target.view.copy;
  let service = "the Service";
  let holder: ContainerId | null = null;
  let stoppedAt: number | null = null;
  let downtime: string | null = null;
  let stays: readonly string[] | null = null;
  // A's newest before its cut, which B's final pull adds to: what the rounds pulled, or what the run saw when it
  // resumes at the cut.
  let adds = newestGuid(phase.writer.view.copy) ?? undefined;
  const note = (id: string, message: string) => step.run(id, () => runEffect(noteRun(run, runId, message)));

  if (phase.start === "rounds") {
    // Before anything stops: B must be able to start what A runs, as the commit will ask again.
    const found = await step.run("02-service", () => runEffect(findHolder(run, runId, A).pipe(
      Effect.flatMap((found) => (found.ok ? startRefusal(run, A, B, expectOf(copy)) : Effect.succeed(null)).pipe(
        Effect.map((refusal) => (refusal === null ? found : { ok: false, refusal: { code: "invalid", message: refusal } } as const)),
      )),
    )));
    const swapped = found.ok ? holderSwapped(run, A, found.holder) : null;
    if (!found.ok || swapped !== null) {
      const refusal = found.ok ? { code: "invalid", message: swapped ?? "" } as const : found.refusal;
      await step.run("02-refuse", () => runEffect(refuseRun(run, runId, refusal)));
      return { runId: run.id, refused: refusal };
    }
    service = found.holder.redactedSpec.name;
    await note("02-copying", `Copying to ${B.name}`);
    try {
      ({ copy, newest: adds } = await runRounds(steps, { A: phase.writer, B, copy, epoch }));
    } catch (error) {
      return stopped(steps, "03-failed", error instanceof Error ? error : new Error(String(error)));
    }
  }

  try {
    if (phase.start === "rounds" || phase.start === "cut") {
      const imaged = await step.run("04-image", () => runEffect(findHolder(run, runId, A).pipe(
        Effect.tap((found) => (found.ok ? copyImage(run, runId, A, found.holder, B) : Effect.void)),
      )));
      if (!imaged.ok) throw new NonRetriableError(imaged.refusal.message);
      // Nothing is stopped yet, so a drain's move whose Container changed ends here and leaves the Service on A.
      const swapped = phase.start === "rounds" ? holderSwapped(run, A, imaged.holder) : null;
      if (swapped !== null) {
        await step.run("04-refuse", () => runEffect(refuseRun(run, runId, { code: "invalid", message: swapped })));
        return { runId: run.id, refused: { code: "invalid", message: swapped } as const };
      }
      service = imaged.holder.redactedSpec.name;
      holder = imaged.holder.containerId;
      // A stops only this Container, and refuses before it stops anything if another runs on the Volume. A drain's
      // Move also needs it still running, so a Service its operator stopped since isn't started on B.
      const pinned = run.kind === "move" && run.args.holder !== undefined;
      const stopped = await setCopy(steps, "05-cut", A, { kind: "writer", epoch: epochOf(phase.writer) }, {
        kind: "mirror",
        from: null,
        target: `f-${epoch}`,
        drain: DRAIN_MS,
        holder,
        running: pinned,
      }, `${A.name} is still stopping ${name}'s Service`);
      if (!stopped.ok) {
        const untouched = untouchedCut(stopped, service, A, name);
        if (untouched !== null) {
          await step.run("05-refuse", () => runEffect(refuseRun(run, runId, { code: "invalid", message: untouched })));
          return { runId: run.id, refused: { code: "invalid", message: untouched } as const };
        }
        throw new NonRetriableError(stopped.message);
      }
      source = stopped.copy;
      // A late cut's time may follow the stop by any amount, which would shorten the downtime, so it has no `at`.
      stoppedAt = stopped.at ?? null;
      await note("05-stopped", `${service} stopped for the final copy`);
    }
    const cut = slotAt(source);
    if (cut === null) throw new NonRetriableError(`${copyName(name, A.name)} holds no final snapshot`);
    if (phase.start !== "start") copy = await pull(steps, "06-final", { B, copy, from: phase.writer.address, target: cut.newest, adds });
    const writerEpoch = copy?.kind === "root" ? copy.epoch : epoch;
    await note("07-starting", `Starting ${service} on ${B.name}`);
    const started = await settle(steps, "07-start", commitAndStart(run, runId, {
      to: B,
      from: A,
      holder,
      expect: expectOf(copy),
      at: cut.newest.guid,
      epoch: writerEpoch,
    }), `${B.name} is still starting ${name}'s Service`);
    if (!started.ok) throw new NonRetriableError(started.message);
    stays = await step.run("08-remove", () => runEffect(removeKept(run, runId, [A])));
    // A late start may have been made before its answer, and the cut's answer follows the stop, so the time is
    // only an estimate either way. Times stamped by different workers can disagree; a negative one says nothing.
    const startedAt = started.at ?? started.lateAt;
    const stopped = stoppedAt === null || startedAt === undefined || startedAt < stoppedAt ? null : formatDuration((startedAt - stoppedAt) / 1000);
    downtime = stopped === null
      ? null
      : started.at === undefined ? `${service} was stopped about ${stopped} (its start was retried)` : `${service} was stopped ${stopped}`;
  } catch (error) {
    // B becomes the writer only through the commit, so a Move that began with B holding no root leaves it a copy to spare.
    return release(steps, "09-failed", error instanceof Error ? error : new Error(String(error)), phase.start === "start" ? undefined : B.id);
  }
  await finish(steps, "09-finish", doneMessage(downtime, stays));
  return { runId: run.id, moved: B.name };
}

/**
 * Seed copies one restore point of this Volume into a new Volume's slot on the same Machine, then lands it as an
 * unregistered root, so the Deploy that follows adopts it. The Machine copies and lands; the run resends the same
 * request until the copy it answers is a root.
 */
async function seedVolume({ step, runEffect, run, runId }: RunSteps, phase: PhaseOf<"seed">) {
  const { args } = phase;
  const source = phase.source.machine;
  const failed = async (id: string, message: string): Promise<never> => {
    await step.run(id, () => runEffect(failRun(run, runId, message)));
    throw new NonRetriableError(message);
  };

  for (let poll = 0; ; poll += 1) {
    if (poll > 0) {
      const wait = PATIENCE_WAITS[poll - 1];
      if (wait === undefined) return failed("03-too-long", `${args.into.name} has not finished copying after ${PATIENCE}`);
      await step.sleep(`03-backoff-${poll}`, `${wait}s`);
    }
    // Ids apart from the 5 s checks' `03-wait-`/`03-seed-`, as in `pull`.
    const copy = await step.run(`03-ask-${poll}`, () => runEffect(sendSwitch(run, runId, source, {
      command: "seed_volume",
      payload: { name: run.dockerVolume, into: args.into.dockerVolume, guid: args.guid, gen: run.gen },
    }, args.into.name).pipe(
      Effect.map((view) => view.copy),
      Effect.catchIf((error) => error instanceof SwitchAttemptError && error.reason === "busy", () => Effect.succeed(null)),
    )));
    if (copy?.kind === "root") break;
    const failure = seedFailureMessage(copy, args.into.name, args.name, source);
    if (failure !== null) return failed("03-failed", failure);
  }

  await step.run("04-finish", () => runEffect(endRun(run, runId, "done", `${args.into.name} copied from ${run.volumeName} on ${source.name}`)));
  return { runId: run.id, seeded: args.into.name };
}

async function sweepOrphans(step: Pick<PloyzStepTools, "run">, runEffect: EffectRunner) {
  const organizations = await step.run("list-organizations", () => runEffect(organizationsWithMachines()));
  let orphanRuns = 0;
  for (const organizationId of organizations) {
    const started = await step.run(`orphans-${organizationId}`, () =>
      runEffect(cleanOrphans(organizationId)));
    orphanRuns += started.length;
  }
  return { orphanRuns };
}

/** What a run's `inngest/function.finished` event says to close its row with: the failure it ended on, or none. */
export const finishedVolumeRun = <Input>(event: Input) => {
  const finished = decodeInngestEnvelope(inngestFunctionFinishedEnvelopeSchema)(event);
  const error = finished.data.error;
  return { functionId: finished.data.function_id, runId: finished.data.run_id, end: { error: error === undefined || error === null ? null : error.message } };
};

const isRunVolume = (functionId: string) =>
  functionId === RUN_VOLUME_FUNCTION_ID || functionId.endsWith(`-${RUN_VOLUME_FUNCTION_ID}`);

const lifecycle = attemptLifecycle({
  run: {
    id: RUN_VOLUME_FUNCTION_ID,
    triggers: [{ event: volumeRunRequested.eventType }],
    cancelOn: [{ event: volumeRunTaken.eventType, match: "data.runId" }],
    handler: runVolume,
  },
  cancelId: "cancel-volume-run",
  closeRun: (runId, end) => closeVolumeRun(runId, end),
  sweep: {
    id: "close-stale-volume-runs",
    closeStale: () => closeStaleVolumeRuns(inngestRunStatus),
    afterSweep: sweepOrphans,
  },
});

export const createCloseFinishedVolumeRun = (inngest: PloyzInngest, runEffect: EffectRunner = runInngestEffect) =>
  inngest.createFunction(
    {
      id: "close-finished-volume-run",
      retries: 3,
      triggers: [{
        event: inngestFunctionFinishedEventType,
        if: `event.data.function_id == '${RUN_VOLUME_FUNCTION_ID}' || event.data.function_id == '${qualifiedFunctionId(RUN_VOLUME_FUNCTION_ID)}'`,
      }],
    },
    async ({ event, step }) => {
      const finished = await step.run("decode-finished", () => finishedVolumeRun(event));
      if (!isRunVolume(finished.functionId)) return { skipped: true };
      return { closed: await step.run("close-run", () => runEffect(closeVolumeRun(finished.runId, finished.end))) };
    },
  );

export const createRunVolume = lifecycle.createRun;
export const createCancelVolumeRun = lifecycle.createCancel;
export const createCloseStaleVolumeRuns = lifecycle.createSweep;
export const createVolumeRunFunctions = (inngest: PloyzInngest) =>
  [...lifecycle.createFunctions(inngest), createCloseFinishedVolumeRun(inngest)] as const;
