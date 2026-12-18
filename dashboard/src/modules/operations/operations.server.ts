import "@tanstack/react-start/server-only";
import { createHash } from "node:crypto";
import type { AcceptedLoss, Act, DestructiveEffect, EnvironmentRef, MachineId, MachineName, ServerRef, ServiceVerb, Signed } from "@ployz/sdk";
import { Effect, Option, Schema } from "effect";
import { type OperationAsked, operationTitle } from "#/modules/operations/asked";
import { agentRefusal, gateOperation, hasApprover, OPERATION_MOVED, operationDigest } from "#/modules/operations/gate.server";
import { proposeCall, type ProposalPlace } from "#/modules/proposals/proposal-link.server";
import { callerEnvironment, type Caller } from "#/modules/identity/actor";
import { hasActiveMachineRemoveAttempt, machineRemovalInProgress } from "#/modules/machines/machine-removal.repository";
import { startMachineRemove } from "#/modules/machines/machine-removal.server";
import { requestNamespaceCleanup } from "#/modules/machines/namespace-cleanup.server";
import { requestCliServerDrain } from "#/modules/machines/server-drain.server";
import type { ServerPolicyChange } from "#/modules/machines/server-policy";
import { planKeyedServerPolicyChange } from "#/modules/machines/server-policy.server";
import { drainRefusal, planClean, planDrain, planIngressOff, planRemove } from "#/modules/machines/server-operations.server";
import { admitOperation, type Admission, type Admitted, bodyDigest, replayed } from "#/modules/operations/keyed.server";
import { OPERATIONS, type RequestScope, VOLUME_ACTIONS, VOLUME_OPERATIONS } from "#/modules/operations/operations";
import type { DataLossIdentity } from "#/modules/runtime/data-loss-identity";
import { decide, kindOf, type Lands, landsIn, type Operation } from "#/modules/policy/decide";
import { type Permission, refusalFor } from "#/modules/organization/permissions";
import { activeServiceAct, busyRefusal, requestServiceAct } from "#/modules/service-act/service-act.server";
import { requestServiceMove, type ServiceMoveInput } from "#/modules/service-move/service-move.server";
import { environmentAsks, environmentIdOf } from "#/modules/config-store/store-lookup.server";
import { planCliServerUpgrade, planRollout, rolloutServers, startRollout } from "#/modules/server-upgrade/server-upgrade.server";
import type { VolumeRunInput } from "#/modules/volume-run/volume-run";
import { admitRun } from "#/modules/volume-run/volume-run.rows.server";
import { planVolumeRun } from "#/modules/volume-run/volume-run.cluster.server";
import { landRollback, planRollback } from "#/modules/volumes/volumes.server";
import { refusal, SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { Conflict, Forbidden, NotFound } from "#/server/public-error";

export type OperationCall = {
  readonly key: string | null;
  /** The digest a person said yes to, when Cloud asked for one. */
  readonly approved: string | null;
  readonly loss?: AcceptedLoss | null | undefined;
  /** The Cloud act an agent sent, which a person's proposal holds when the call needs one. */
  readonly act?: Omit<Act, "attempt">;
  readonly removal?: Signed | undefined;
};

const refused = (refusal: Extract<Admission, { ok: false }>["refusal"]) => ({ ok: false, refusal }) as const;

const lossVersion = (effects: readonly DestructiveEffect[]) =>
  createHash("sha256").update(effects.map(({ node }) => node).sort().join("\n")).digest("hex").slice(0, 16);

const deletedVolumes = (asked: Pick<OperationAsked, "effects">) => asked.effects.filter(({ kind }) => kind === "deletes_volume");

const coveringLoss = (asked: Pick<OperationAsked, "effects">): AcceptedLoss | null => {
  const effects = deletedVolumes(asked);
  if (effects.length === 0) return null;
  return { volumes: [...new Set(effects.map(({ name, node }) => name ?? node))].sort(), version: lossVersion(effects) };
};

function uncovered(asked: OperationAsked, call: OperationCall) {
  if (call.loss === undefined) return null;
  const covering = coveringLoss(asked);
  if (covering === null) return null;
  const named = [...new Set(call.loss?.volumes ?? [])].sort();
  if (call.loss?.version === covering.version && named.join("\n") === covering.volumes.join("\n")) return null;
  return refused({
    code: "confirmation_required",
    message: `This deletes the data in ${covering.volumes.join(", ")}. Nothing changed.`,
    details: { effects: deletedVolumes(asked), accept: covering.volumes, version: covering.version, writes: "none" },
  });
}

const gate = (caller: Caller, call: OperationCall, asked: OperationAsked, place: ProposalPlace = null) => Effect.gen(function* () {
  const loss = uncovered(asked, call);
  if (loss !== null) return loss;
  const gated = yield* place === null
    ? gateOperation(caller, call.approved, asked)
    : gateOperation(caller, call.approved, asked, { environment: place.environmentId }, kindOf(caller) === "agent" ? (yield* environmentAsks(caller.organization.id, place.project, place.environmentId)) ?? {} : {});
  if (gated.ok || gated.asksPerson === undefined || call.act === undefined) return gated;
  return refused(yield* proposed(caller, place, call.act, asked));
});

const proposed = (caller: Caller, place: ProposalPlace, act: Omit<Act, "attempt">, asked: OperationAsked) =>
  proposeCall(caller, place, { verb: "call", call: { act }, title: operationTitle(asked.verb, asked.name), effects: asked.effects, digest: operationDigest(asked) });

const actor = (caller: Caller) => ({ userId: caller.userId, organizationId: caller.organization.id, credential: caller.credential });

/**
 * Why `caller` may not use `requires` where it `lands`, as an operation's refusal, or null when they may. A token holds
 * only what its grant leaves of its maker's role, and writes only the one Environment it was made for: never a
 * Server-wide operation, which lands in the Organization.
 */
export const refusedFor = (caller: Caller, requires: Permission, lands: Lands) => {
  const decision = decide(caller, requires, { lands });
  if (decision.effect !== "deny") return null;
  return decision.rule.id === "token:environment"
    ? refused({ code: "forbidden", message: decision.reason, details: { environment: callerEnvironment(caller) ?? null } })
    : refused({ code: "forbidden", message: decision.reason, details: { permission: requires } });
};

/** What a run of `K` may answer: one declaring a request scope succeeds only with the attempt the ledger admitted. */
type Answer<K extends keyof typeof OPERATIONS> = (typeof OPERATIONS)[K]["idempotency"] extends RequestScope
  ? Admitted | null
  : unknown;

const holding = <K extends Operation & keyof typeof OPERATIONS, A extends Answer<K>, E, R>(caller: Caller, action: K, environment: string | null | undefined, run: Effect.Effect<A, E, R>) =>
  Effect.gen(function* () {
    const lands = landsIn(environment);
    const refusal = refusedFor(caller, OPERATIONS[action].requires, lands);
    if (refusal !== null) return refusal;
    const decision = decide(caller, action, { lands });
    return decision.effect === "deny" ? refused({ code: "forbidden", message: decision.reason, details: null }) : yield* run;
  });

/**
 * Null when no Server of the Organization has `machineId`. Its run keeps `serverName`, the name the caller showed, else
 * the Server's name in the frame it planned from.
 */
export const drainServer = (caller: Caller, machineId: MachineId, call: OperationCall, serverName?: MachineName) =>
  holding(caller, "server.drain", undefined, Effect.gen(function* () {
    const request = { tool: OPERATIONS["server.drain"].idempotency, key: call.key, body: { machineId } };
    const answered = yield* replayed(caller.organization.id, request);
    if (answered !== undefined) return answered;
    const plan = yield* planDrain(caller.organization.id, machineId);
    if (plan === null) return null;
    const refusal = drainRefusal(plan);
    if (refusal !== null) return yield* refusal;
    return yield* admitOperation(caller.organization.id, request, Effect.gen(function* () {
      const gated = yield* gate(caller, call, { ...plan, ployz: `ployz server drain ${plan.name}` });
      if (!gated.ok) return refused(gated.refusal);
      return (attemptId: string) => requestCliServerDrain(actor(caller), {
        attemptId, machineId, targets: plan.targets, planDigest: operationDigest(plan), approved: call.approved === operationDigest(plan), serverName: serverName || plan.name,
      })
        .pipe(Effect.map((id) => ({ ok: true, id }) as const));
    }));
  }));

export const upgradeServer = (
  caller: Caller, input: { readonly machineId: MachineId; readonly channel: string | undefined }, call: OperationCall, serverName?: MachineName,
) =>
  holding(caller, "server.upgrade", undefined,
    admitOperation(caller.organization.id, { tool: OPERATIONS["server.upgrade"].idempotency, key: call.key, body: input }, Effect.gen(function* () {
      return yield* planCliServerUpgrade(actor(caller), input, serverName);
    })));

/** Upgrades every Server behind along the Organization's Release Channel: the channel and the Servers the Rollout takes, with their attempts. */
export const upgradeBehind = (caller: Caller, channel: string | undefined, call: OperationCall) =>
  holding(caller, "server.upgrade", undefined, Effect.gen(function* () {
    const plan = yield* planRollout(caller.organization.id, channel);
    if (!plan.ok) return refused(plan.refusal);
    const request = { tool: OPERATIONS["server.upgrade"].idempotency, key: call.key, body: { behind: true, channel: channel ?? null } };
    const admission = yield* admitOperation(caller.organization.id, request, Effect.succeed(startRollout(actor(caller), plan.value)));
    if (!admission.ok) return admission;
    return { ...admission, value: { channel: plan.value.channel, servers: yield* rolloutServers(caller.organization.id, admission.id) } };
  }));

/** The dashboard's Upgrade of Server `machineId`, or of every Server behind when it is null, keyed by `requestId`. */
export const requestServerUpgrade = (caller: Caller, input: { readonly machineId: MachineId | null; readonly requestId: string }) =>
  Effect.gen(function* () {
    const refusal = refusedFor(caller, OPERATIONS["server.upgrade"].requires, "organization");
    if (refusal !== null) return yield* new Forbidden({ message: refusal.refusal.message, userFacing: true });
    const call = { key: input.requestId, approved: null };
    const admission = input.machineId === null
      ? yield* upgradeBehind(caller, undefined, call)
      : yield* upgradeServer(caller, { machineId: input.machineId, channel: undefined }, call);
    return admission.ok ? { ok: true } as const : refused(admission.refusal);
  });

export const setServer = (caller: Caller, machineId: MachineId, change: ServerPolicyChange, call: OperationCall) =>
  holding(caller, "server.set", undefined, admitOperation(caller.organization.id, { tool: OPERATIONS["server.set"].idempotency, key: call.key, body: { machineId, change } }, Effect.gen(function* () {
    const servicesOff = change.acceptsServices === false;
    const plan = change.acceptsIngress === false || servicesOff ? yield* planIngressOff(caller.organization.id, machineId, change) : null;
    if (plan === null && servicesOff) return refused({ code: "conflict", message: SERVERS_UNANSWERED_MESSAGE, details: null });
    if (plan !== null) {
      const off = [change.acceptsIngress === false && "--accepts-ingress=false", change.acceptsServices === false && "--accepts-services=false"].filter((flag) => flag !== false);
      const gated = yield* gate(caller, call, { ...plan, ployz: `ployz server set ${plan.name} ${off.join(" ")}` });
      if (!gated.ok) return refused(gated.refusal);
    }
    return yield* planKeyedServerPolicyChange(caller, machineId, change);
  })));

export const cleanNamespace = (caller: Caller, namespace: string, call: OperationCall) =>
  holding(caller, "namespace.clean", undefined, admitOperation(caller.organization.id, { tool: OPERATIONS["namespace.clean"].idempotency, key: call.key, body: { namespace } }, Effect.gen(function* () {
    const plan = yield* planClean(caller.organization.id, namespace);
    const gated = yield* gate(caller, call, { ...plan, ployz: `ployz server clean ${namespace}` });
    if (!gated.ok) return refused(gated.refusal);
    return (attemptId: string) => requestNamespaceCleanup(actor(caller), {
      attemptId,
      namespace,
      confirmDataLoss: plan.doomed.map(({ identity }) => identity),
    }).pipe(Effect.map((id) => ({ ok: true, id }) as const));
  })));

/** Takes Server `machineId` out of the Cluster, losing whatever only it holds unconfirmed. Null when no Server has `machineId`. */
export const forgetServer = (caller: Caller, machineId: MachineId, call: OperationCall, serverName?: MachineName) =>
  removeServer(caller, machineId, null, call, serverName);

/** The dashboard's Forget of Server `machineId`: only a Caller who may remove Servers; answers the removal's id. */
export const forgetServerFromDashboard = (caller: Caller, machineId: MachineId, key: string, removal: Signed | undefined) =>
  Effect.gen(function* () {
    const refusal = refusedFor(caller, OPERATIONS["server.forget"].requires, "organization");
    if (refusal !== null) return yield* new Forbidden({ message: refusal.refusal.message, userFacing: true });
    const admission = yield* forgetServer(caller, machineId, { key, approved: null, removal });
    if (admission === null) return yield* new NotFound({ message: "The server was not found." });
    if (admission.ok) return { id: admission.id };
    return yield* new Conflict({ userFacing: true, message: admission.refusal.message });
  });

/** The dashboard's Remove of Server `machineId`, losing the Volumes its dialog `confirmed`: answers the removal's id. */
export const removeServerFromDashboard = (
  caller: Caller, machineId: MachineId, confirmed: readonly DataLossIdentity[], key: string, removal: Signed | undefined,
) =>
  Effect.gen(function* () {
    const refusal = refusedFor(caller, OPERATIONS["server.remove"].requires, "organization");
    if (refusal !== null) return yield* new Forbidden({ message: refusal.refusal.message, userFacing: true });
    const admission = yield* removeServer(caller, machineId, confirmed, { key, approved: null, removal });
    if (admission === null) return yield* new NotFound({ message: "The Server was not found." });
    if (admission.ok) return { id: admission.id };
    return yield* new Conflict({ userFacing: true, message: admission.refusal.message });
  });

const removalActOf = (tool: RequestScope, forget: boolean, server: ServerRef, plan: Pick<OperationAsked, "effects">): NonNullable<OperationCall["act"]> => ({
  digest: bodyDigest(tool, { server }),
  action: forget ? { action: "forget_server", server } : { action: "remove_server", server, loss: coveringLoss(plan) },
});

/**
 * Takes Server `machineId` out of the Cluster and revokes its keys. The Volumes only it holds are lost: the caller
 * `confirmed` each of them, or, with `null` (a Forget), confirmed forgetting the Server, as the dashboard's dialog
 * and `ployz server forget` ask. Null when no Server has `machineId`. Its
 * run keeps `serverName`, the name the caller showed, else the Server's name in the frame it planned from.
 */
export const removeServer = (
  caller: Caller, machineId: MachineId, confirmed: readonly DataLossIdentity[] | null, call: OperationCall, serverName?: MachineName,
) =>
  holding(caller, confirmed === null ? "server.forget" : "server.remove", undefined, Effect.gen(function* () {
    const forget = confirmed === null;
    const tool = forget ? OPERATIONS["server.forget"].idempotency : OPERATIONS["server.remove"].idempotency;
    const body = forget ? { machineId } : { machineId, confirmed };
    const organizationId = caller.organization.id;
    const request = { tool, key: call.key, body };
    const answered = yield* replayed(organizationId, request);
    if (answered !== undefined) return answered;
    if (forget && caller.via === "cli" && kindOf(caller) === "full" && (yield* hasActiveMachineRemoveAttempt(organizationId, machineId))) {
      return yield* machineRemovalInProgress();
    }
    const plan = yield* planRemove(organizationId, machineId, confirmed);
    if (plan === null) return null;
    const act = call.act ?? (kindOf(caller) === "agent" ? removalActOf(tool, forget, { machine: machineId, name: serverName || plan.name }, plan) : undefined);
    return yield* admitOperation(organizationId, request, Effect.gen(function* () {
      const asked = { ...plan, ployz: `ployz server ${forget ? "forget" : "rm"} ${plan.name}` };
      const gated = yield* gate(caller, { ...call, act }, asked);
      if (!gated.ok) return refused(gated.refusal);
      const unsignedAgentForget = !plan.last && caller.via !== "dashboard" && act !== undefined && call.removal === undefined;
      if (unsignedAgentForget && (yield* hasApprover(organizationId))) return refused(yield* proposed(caller, null, act, asked));
      return (id: string) => startMachineRemove({
        approval: call.removal ?? null,
        id,
        organizationId,
        requestedByUserId: caller.userId,
        machineId,
        serverName: serverName || plan.name,
        confirmDataLoss: forget ? [] : [...confirmed],
      }).pipe(Effect.map((started) => ({ ok: true, id: started.id }) as const));
    }));
  }));

const Linked = Schema.Struct({ url: Schema.String });

const askRefusal = (caller: Caller, requires: Permission) => {
  if (caller.via !== "dashboard" || kindOf(caller) !== "full") return "Ask from the dashboard, signed in as yourself.";
  if (decide(caller, "approvals:answer").effect === "deny") return refusalFor("approvals:answer");
  return decide(caller, requires, { lands: "organization" }).effect === "deny" ? null : "You can do this yourself.";
};

export const askRemoval = (caller: Caller, machineId: MachineId, confirmed: readonly DataLossIdentity[] | null) =>
  Effect.gen(function* () {
    const forget = confirmed === null;
    const action = forget ? "server.forget" : "server.remove";
    const { requires } = OPERATIONS[action];
    const refused = askRefusal(caller, requires);
    if (refused !== null) return yield* new Forbidden({ message: refused, userFacing: true });
    const plan = yield* planRemove(caller.organization.id, machineId, confirmed);
    if (plan === null) return yield* new NotFound({ message: "The server was not found." });
    if (plan.last) return yield* new Conflict({ userFacing: true, message: "Only an owner or admin can remove your only server." });
    const act = removalActOf(OPERATIONS[action].idempotency, forget, { machine: machineId, name: plan.name }, plan);
    const asked = yield* proposeCall(caller, null, {
      verb: "call", call: { act }, title: operationTitle(plan.verb, plan.name), effects: plan.effects, digest: operationDigest(plan), lacks: requires,
    });
    const linked = Schema.decodeUnknownOption(Linked)(asked.details);
    return Option.isSome(linked) ? { url: linked.value.url } : yield* Effect.die("a proposal answered no link");
  });

/** The ID of the Environment `environment` names, or null when the Store finds none, which only an unlimited caller passes. */
export const knownEnvironmentId = (organizationId: string, environment: EnvironmentRef) =>
  environmentIdOf(organizationId, environment).pipe(Effect.catchTag("StoreRefused", () => Effect.succeed(null)));

/** A Volume Run whose id is its attempt, so a replayed request reads back the run it started. */
export const runVolume = (
  caller: Caller,
  input: { readonly volumeId: string; readonly environment: EnvironmentRef } & VolumeRunInput,
  call: OperationCall,
) =>
  Effect.flatMap(knownEnvironmentId(caller.organization.id, input.environment), (environmentId) => holding(caller, VOLUME_ACTIONS[input.kind], environmentId, admitOperation(caller.organization.id, { tool: VOLUME_OPERATIONS[input.kind].idempotency, key: call.key, body: input }, Effect.gen(function* () {
    const planned = yield* planVolumeRun(caller.organization.id, input);
    if (!planned.ok) return refused(planned.refusal);
    const asked = planned.asked === null ? null : {
      ...planned.asked,
      alwaysAsks: true,
      ...(input.kind === "restore" && { ployz: `ployz volume restore ${planned.volume.volumeName} --from ${input.args.from}` }),
    } satisfies OperationAsked;
    if (asked !== null) {
      const place = { environmentId: planned.volume.environmentId, project: planned.environment.project, environment: planned.environment.name, namespace: null };
      const gated = yield* gate(caller, call, asked, place);
      if (!gated.ok) return refused(gated.refusal);
    }
    // A delete deletes only the copies the Servers reported as this person asked.
    const copies = "copies" in planned ? planned.copies : undefined;
    const who = copies === undefined ? actor(caller) : { ...actor(caller), confirmed: { by: "person" as const, copies: [...copies] } };
    return (runId: string) => admitRun(who, planned.input, planned.volume, runId)
      .pipe(Effect.map((inserted) => inserted.ok
        ? { ok: true, id: inserted.run.id } as const
        : { ok: false, refusal: inserted.refusal, busy: inserted.busy } as const));
  }))));

export const rollbackAsked = (volumeId: string, snapshot: string, plan: Effect.Success<ReturnType<typeof planRollback>>): OperationAsked => ({
  subject: `volume:${volumeId}`,
  action: "volume.rollback",
  verb: "rollback",
  name: `${plan.volume.name} to ${snapshot}, taken ${new Date(plan.point.takenAtSeconds * 1000).toISOString().slice(0, 16).replace("T", " ")} UTC`,
  preview: { volume: volumeId, machine: plan.server.machine, point: plan.point.guid },
  effects: [{ kind: "restores_volume", name: plan.volume.name, node: volumeId, path: `volumes.${plan.volume.name}` }],
  ployz: `ployz volume rollback ${plan.volume.name} --to ${snapshot}`,
});

export const rollbackVolume = (
  caller: Caller,
  input: { readonly volumeId: string; readonly environment: EnvironmentRef; readonly environmentId: string; readonly snapshot: string },
  call: OperationCall,
  copy: Signed | undefined,
) =>
  holding(caller, "volume.rollback", input.environmentId, Effect.gen(function* () {
    const plan = yield* planRollback(caller.organization.id, input.environment, input.volumeId, input.snapshot);
    const asked = rollbackAsked(input.volumeId, input.snapshot, plan);
    if (copy === undefined) {
      const { project, environment } = input.environment;
      if (call.act === undefined || project == null || environment == null || !(yield* hasApprover(caller.organization.id))) return refused(agentRefusal(asked));
      const place = { environmentId: input.environmentId, project, environment, namespace: null };
      return refused(yield* proposed(caller, place, call.act, asked));
    }
    if (call.approved !== operationDigest(asked)) return refused(refusal("conflict", OPERATION_MOVED));
    return { ok: true, restored: yield* landRollback(caller.organization.id, input.environment, plan, copy) } as const;
  }));

/** What a stop or restart interrupts, as a person says yes to it; a start interrupts nothing. */
const interrupts = (input: {
  readonly environmentId: string;
  readonly place: string;
  readonly service: string;
  readonly namespace: string;
  readonly runtime: string;
  readonly verb: ServiceVerb;
  readonly only: ServerRef | null;
}): OperationAsked | null => {
  if (input.verb === "start") return null;
  return {
    subject: `service:${input.environmentId}/${input.service}`,
    action: `service.${input.verb}`,
    verb: input.verb,
    name: `${input.service} in ${input.place}${input.only === null ? "" : ` on ${input.only.name}`}`,
    preview: {
      environment: input.environmentId,
      service: input.service,
      namespace: input.namespace,
      runtime: input.runtime,
      only: input.only === null ? null : { machine: input.only.machine } },
    effects: [{
      kind: input.verb === "stop" ? "stops_service" : "restarts_service",
      name: input.service,
      node: `${input.environmentId}/${input.service}`,
      path: `services.${input.service}`,
    }],
  };
};

export const actService = (
  caller: Caller,
  input: {
    readonly environmentId: string;
    readonly project: string;
    readonly environment: string;
    readonly place: string;
    readonly service: string;
    readonly namespace: string;
    readonly runtime: string;
    readonly verb: ServiceVerb;
    readonly only: ServerRef | null;
    readonly digest: string;
    readonly proposal?: { readonly id: string; readonly step: number };
  },
  call: OperationCall,
) =>
  holding(caller, `service.${input.verb}`, input.environmentId, admitOperation(
    caller.organization.id,
    { tool: OPERATIONS[`service.${input.verb}`].idempotency, key: call.key, body: { environmentId: input.environmentId, service: input.service, only: input.only } },
    Effect.gen(function* () {
      const { environment: _environment, project: _project, ...act } = input;
      const run = (attemptId: string) => requestServiceAct(actor(caller), { attemptId, ...act });
      const interrupted = interrupts(input);
      if (interrupted === null) return run;
      const busy = yield* activeServiceAct(caller.organization.id, input);
      if (busy !== null) return refused(busyRefusal(input.service, busy));
      const place = { environmentId: input.environmentId, project: input.project, environment: input.environment, namespace: input.namespace };
      const gated = yield* gate(caller, call, interrupted, place);
      if (!gated.ok) return refused(gated.refusal);
      return run;
    }),
  ));

export const moveService = (
  caller: Caller,
  input: Omit<ServiceMoveInput, "attemptId"> & { readonly runtime: string },
  call: OperationCall,
) =>
  holding(caller, "service.move", input.environmentId, admitOperation(
    caller.organization.id,
    { tool: OPERATIONS["service.move"].idempotency, key: call.key, body: { environmentId: input.environmentId, service: input.service, from: input.from, to: input.to } },
    Effect.succeed((attemptId: string) => requestServiceMove(actor(caller), { attemptId, ...input })),
  ));
