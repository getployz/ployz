import "@tanstack/react-start/server-only";

import type { MachineId, Signed } from "@ployz/sdk";
import { Data, Effect, Option } from "effect";
import { machineRemoveRequested } from "#/modules/machines/machines.events";
import type { Actor } from "#/modules/identity/actor";
import {
  type DataLossList,
} from "#/modules/runtime/data-loss-confirm";
import { type PloyzSdkError, rpcErrorCode, rpcErrorMessage, sdkFailureMessage } from "#/modules/runtime/ployz.server";
import { requireAccess } from "#/modules/organization/access.server";
import { OrganizationRuntime, RUNTIME_ROWS_TIMEOUT_MS } from "#/modules/runtime/organization-runtime.server";
import type { EnqueueMachineRemoveInput, GetMachineRemoveAttemptInput, LoadMachineDataLossInput, MachineRemoveAttemptContext, RemoveMachineOutcome } from "#/modules/machines/machine-removal";
import { removalLack } from "#/modules/machines/machine-removal";
import {
  claimMachineRemoveAttempt,
  completeMachineRemoveAttempt,
  loadAuthorizedMachineRemoveAttempt,
  loadMachineRemoveApproval,
  loadMachineRemoveAttempt,
  loadMachineRemoveAttemptByRun,
  markOwnedMachineRemoveSent,
  requestMachineRemoveAttempt,
} from "#/modules/machines/machine-removal.repository";
import { enqueueEvent } from "#/modules/inngest/outbox.server";
import { Database } from "#/server/database.server";
import { NotFound, Validation } from "#/server/public-error";
import { forgetEmptiedPairing } from "#/modules/machines/pairing-removal.server";
import { dropRemovedServer } from "#/modules/machines/pairing-release.server";
import { loadOrganizationConnections } from "#/modules/runtime/connections.server";
import { nameLostVolumes, planRemove } from "#/modules/machines/server-operations.server";
import { storeSystem } from "#/modules/config-store/config-store.server";
import { observeOrganization } from "#/modules/volume-run/volume-run.orphans.server";
import { releaseLanesOff } from "#/modules/volume-run/volume-run.cluster.server";
import { viewServers } from "#/modules/runtime/daemon-compat";

export class MachineRemovalProviderFailure extends Data.TaggedError(
  "MachineRemovalProviderFailure",
)<{ readonly operation: string; readonly cause: unknown }> {
  readonly publicErrorCategory = "internal" as const;
}

export function asRemoveMachineOutcome<R>(
  run: Effect.Effect<void, PloyzSdkError, R>,
  servers: readonly { readonly id: string; readonly name: string }[] = [],
) {
  return run.pipe(
    Effect.as<RemoveMachineOutcome>({ kind: "removed", last: false }),
    Effect.catchTag("ServerLacks", (lack) =>
      Effect.succeed({
        kind: "refused" as const,
        failureCode: "server_lacks",
        message: sdkFailureMessage(lack, servers),
      } satisfies RemoveMachineOutcome),
    ),
    Effect.catchTag("MissingDataLossIdentities", (cause) =>
      Effect.succeed({
        kind: "missing_identities" as const,
        identities: cause.identities,
      } satisfies RemoveMachineOutcome),
    ),
    // A refusal changed nothing and says why; retrying it only delays the same answer. An enforcing Server refuses
    // Cloud's removal as forbidden until an approved device asks.
    Effect.catchIf(
      (cause) => rpcErrorCode(cause) === "conflict" || rpcErrorCode(cause) === "forbidden",
      (cause) =>
        Effect.succeed({
          kind: "refused" as const,
          failureCode: rpcErrorCode(cause) === "forbidden" ? "forbidden" : "conflict",
          message: rpcErrorMessage(cause) ?? "The Server refused its removal.",
        } satisfies RemoveMachineOutcome),
    ),
    Effect.mapError(
      (cause) =>
        new MachineRemovalProviderFailure({
          operation: "remove machine",
          cause,
        }),
    ),
  );
}

/** Why a Server Cloud reaches only through itself can't be removed while `others` are listed, and what unblocks it. */
function carriedOnlyBy(name: string, others: readonly string[]) {
  const listed = others.join(", ");
  return `${name} can't carry its own removal, and Ployz Cloud can't reach ${listed} to carry it. `
    + `Bring ${others.length === 1 ? listed : "one of them"} back online, or forget the Servers that are gone, then retry. No changes made.`;
}

/**
 * Takes the Server out of the Cluster under Cloud's own connection: another Server forgets it, so its row goes and every
 * Member refuses its key. Nothing is sent to the Server itself. The last Server has no other to forget it: the Cluster
 * goes with it, and `releaseServerActivity` lets go of it. The Server that forgets takes it from Cloud only with the
 * approval the attempt carries: the passkey's or Device's of whoever asked or approved. A step retry sends the same Forget again, which is
 * idempotent. A run whose attempt is no longer its running attempt asks nothing and answers superseded. The pairing
 * generation Cloud reached the Cluster through comes back with the outcome, as the witness `releaseServerActivity`
 * checks before it lets go of anything.
 */
export const removeMachineActivity = Effect.fn("MachineRemoval.remove")(
  function* (attempt: Pick<MachineRemoveAttemptContext, "id" | "organizationId" | "machineId"> & {
    readonly inngestRunId: string;
  }) {
    const access = yield* loadOrganizationConnections(attempt.organizationId);
    const runtime = yield* OrganizationRuntime;
    // The Engine refuses to forget the Server it was entered by while another is listed, so Cloud enters by another.
    const avoiding = yield* runtime.open(attempt.organizationId, { avoiding: attempt.machineId });
    const session = avoiding.status === "connected" ? avoiding : yield* runtime.open(attempt.organizationId, { only: attempt.machineId });
    if (access.kind !== "ready" || session.status !== "connected") {
      return yield* new MachineRemovalProviderFailure({
        operation: "open organization runtime",
        cause: session,
      });
    }
    // Without a frame every Server's capabilities are unknown, and an unknown capability attempts.
    const frame = yield* Effect.option(session.connected.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS));
    const servers = viewServers(Option.getOrNull(frame));
    const machine = attempt.machineId;
    // Without a frame, the other paired Servers stand in for the ones the Engine lists.
    const others = Option.isSome(frame)
      ? servers.flatMap((server) => server.id === machine ? [] : [server.name])
      : access.connections.flatMap((connection) =>
        connection.machine_id === undefined || connection.machine_id === machine ? [] : [connection.name ?? connection.machine_id]);
    const last = others.length === 0;
    const lack = last ? null : removalLack(servers, {
      target: machine,
      entries: access.connections.flatMap((connection) => connection.machine_id ?? []),
    });
    if (lack !== null) {
      return { kind: "refused", failureCode: "server_lacks", message: sdkFailureMessage(lack, servers), generation: access.generation } as const;
    }
    if (!last && avoiding.status !== "connected") {
      const name = servers.find((server) => server.id === machine)?.name ?? machine;
      return { kind: "refused", failureCode: "conflict", message: carriedOnlyBy(name, others), generation: access.generation } as const;
    }
    const owned = yield* markOwnedMachineRemoveSent({ attemptId: attempt.id, inngestRunId: attempt.inngestRunId });
    if (!owned) return { kind: "superseded" } as const;
    if (last) return { kind: "removed", last: true, generation: access.generation } as const;
    const approval = yield* loadMachineRemoveApproval(attempt.id);
    const outcome = yield* asRemoveMachineOutcome(session.connected.removeMachineMembership(machine, approval), servers);
    return { ...outcome, generation: access.generation };
  },
);

/**
 * The leaving Server's name and the Volumes it writes, read once. A Server whose copies don't answer writes nothing,
 * whatever its membership reads, so removing a dying Server never waits on it.
 */
export const observeLeavingServerActivity = Effect.fn("MachineRemoval.observeLeaving")(function* (input: {
  organizationId: string; machineId: MachineId;
}, observe: typeof observeOrganization = observeOrganization) {
  const id = input.machineId;
  const runtime = yield* OrganizationRuntime;
  const session = yield* runtime.open(input.organizationId);
  if (session.status !== "connected") {
    return yield* new MachineRemovalProviderFailure({ operation: "open organization runtime", cause: session });
  }
  const { machines } = yield* session.connected.runtimeRows(RUNTIME_ROWS_TIMEOUT_MS);
  const leaving = machines.find(({ machine }) => machine.id === id);
  const observed = yield* observe(input.organizationId);
  const writes = observed.copies.flatMap((copy) => copy.machine_id === id && copy.role === "writer" ? [copy.name] : []);
  return { machine: { id, name: leaving?.machine.name ?? null }, writes };
}, Effect.scoped);

export const releaseLeavingLanesActivity = (input: {
  organizationId: string; machineId: MachineId; name: string | null; writes: readonly string[];
}) => releaseLanesOff(input.organizationId, { id: input.machineId, name: input.name }, input.writes);

/**
 * What a removed Server leaves of Cloud's hold. `dropRemovedServer` drops the Server's row of the witnessed pairing, its
 * device keys and enrollment tokens with it. When that was the pairing's last Server, the Store lets go of everything
 * that ran, and then Cloud forgets the pairing: the Server itself is never told, and keeps running what it ran.
 */
export const releaseServerActivity = Effect.fn("MachineRemoval.release")(function* (input: {
  organizationId: string; machineId: MachineId; generation: string;
}) {
  const dropped = yield* dropRemovedServer({ ...input, removal: "removed" });
  if (dropped.kind === "unconfirmed_last") return yield* Effect.die(new Error("A removal Cloud ran is never unconfirmed."));
  if (dropped.kind !== "last") return dropped;
  // The Store lets go first, while the pairing still fences a replacement: if this fails, nothing more is deleted and
  // the step retries; a replay finding the pairing gone skips it.
  yield* storeSystem(input.organizationId, { event: "cluster_forgotten" });
  return yield* forgetEmptiedPairing(input.organizationId, input.generation);
});

function isTerminalMachineRemove(attempt: MachineRemoveAttemptContext) {
  return (
    attempt.state === "succeeded" ||
    attempt.state === "failed" ||
    attempt.state === "cancelled" ||
    attempt.state === "missing_identities"
  );
}

export const prepareMachineRemoveAttemptActivity = Effect.fn(
  "MachineRemoval.prepare",
)(function* (input: {
  readonly attemptId: string;
  readonly inngestRunId: string;
  readonly now: Date;
}) {
  const existing = yield* loadMachineRemoveAttempt(input.attemptId);
  if (existing === null) {
    return { kind: "missing" as const, attemptId: input.attemptId };
  }
  if (isTerminalMachineRemove(existing)) {
    return { kind: "terminal" as const, attempt: existing };
  }
  const claimed = yield* claimMachineRemoveAttempt(input);
  return { kind: "ready" as const, attempt: claimed.attempt };
});

export const failOwnedMachineRemoveAttemptActivity = Effect.fn(
  "fail-machine-remove",
)(function* (input: {
  readonly attemptId: string;
  readonly inngestRunId: string;
  readonly now: Date;
}) {
  const attempt = yield* loadMachineRemoveAttempt(input.attemptId);
  if (
    attempt === null ||
    attempt.state !== "running" ||
    attempt.inngestRunId !== input.inngestRunId
  ) {
    return { state: "skipped" as const };
  }
  yield* completeMachineRemoveAttempt({
    ...input,
    completion: {
      state: "failed",
      failureCode: "retry_exhausted",
      failureMessage: "Machine remove retries were exhausted.",
    },
  });
  return { state: "failed" as const };
});

export const cancelMachineRemoveAttemptActivity = Effect.fn(
  "MachineRemoval.cancelOwned",
)(function* (input: {
  readonly inngestRunId: string;
  readonly now: Date;
}) {
  const attempt = yield* loadMachineRemoveAttemptByRun(
    input.inngestRunId,
  );
  if (attempt === null || attempt.state !== "running") {
    return { state: "skipped" as const };
  }
  yield* completeMachineRemoveAttempt({
    attemptId: attempt.id,
    inngestRunId: input.inngestRunId,
    now: input.now,
    completion: {
      state: "cancelled",
      failureCode: "cancelled",
      failureMessage: "Machine remove was cancelled.",
    },
  });
  return { state: "cancelled" as const };
});

export const loadMachineDataLoss = Effect.fn("MachineRemoval.loadDataLoss")(
  function* (actor: Actor, input: LoadMachineDataLossInput) {
    const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:remove");
    const runtime = yield* OrganizationRuntime;
    const session = yield* runtime.open(organization.id);
    if (session.status !== "connected") {
      return yield* new MachineRemovalProviderFailure({
        operation: "open organization runtime",
        cause: session,
      });
    }
    const rust = yield* session.connected
      .dataLossIfMachineRemoved(input.machineId)
      .pipe(
        Effect.map((observed) => observed.data_loss),
        Effect.mapError(
          (cause) =>
            new MachineRemovalProviderFailure({
              operation: "load machine data loss",
              cause,
            }),
        ),
      );
    const dataLoss = {
      rust,
      cloud: [{ kind: "machine", name: input.machineId }],
    } satisfies DataLossList;
    return { ...dataLoss, names: yield* nameLostVolumes(organization.id, rust) };
  },
);

/** The passkey's approval as the browser sent it. Only its shape is read here: the Server that forgets checks all of it. */
export const signedRemoval = (text: string | undefined) => text === undefined ? Effect.succeed(null) : Effect.try({
  // SAFETY: only the shape is assumed; the SDK and the Server parse the approval in full and refuse one that doesn't check out.
  try: () => JSON.parse(text) as Signed,
  catch: () => new Validation({ message: "That approval didn't read. Try again." }),
});

export const enqueueMachineRemove = Effect.fn("MachineRemoval.enqueue")(
  function* (actor: Actor, input: EnqueueMachineRemoveInput) {
    const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:remove");
    // The same frame check an agent's removal runs: a Server Cloud doesn't see is never sent a removal.
    const plan = yield* planRemove(organization.id, input.machineId, input.confirmDataLoss);
    if (plan === null) {
      return yield* new NotFound({ message: "The Server was not found." });
    }
    return yield* startMachineRemove({
      approval: yield* signedRemoval(input.approval),
      organizationId: organization.id,
      requestedByUserId: actor.userId,
      machineId: input.machineId,
      serverName: plan.name,
      confirmDataLoss: [...input.confirmDataLoss],
    });
  },
);

/**
 * Start the one durable removal of a Server, the dashboard's and `ployz server rm`'s alike; both follow its attempt.
 * The attempt and its run's event commit together.
 */
export const startMachineRemove = Effect.fn("MachineRemoval.start")(
  function* (input: Parameters<typeof requestMachineRemoveAttempt>[0]) {
    const { transaction } = yield* Database;
    return yield* transaction(Effect.gen(function* () {
      const requested = yield* requestMachineRemoveAttempt(input);
      yield* enqueueEvent(machineRemoveRequested.create({ attemptId: requested.id }));
      return requested;
    }));
  },
);

export const getMachineRemoveAttempt = Effect.fn("MachineRemoval.getAttempt")(
  function* (actor: Actor, input: GetMachineRemoveAttemptInput) {
    const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:read");
    const attempt = yield*
      loadAuthorizedMachineRemoveAttempt({
        attemptId: input.attemptId,
        organizationId: organization.id,
      });
    if (attempt !== null) return attempt;
    return yield* new NotFound({
      message: "The machine removal attempt was not found.",
    });
  },
);
