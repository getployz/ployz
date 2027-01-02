import "@tanstack/react-start/server-only";
import type { ClusterBackups, MachineId, RuntimeView } from "@ployz/sdk";
import { volumeOrigin } from "@ployz/sdk/config";
import { Effect } from "effect";
import { type PloyzSdkError, type PloyzSession, refusalWords, refusedByClusterState } from "#/modules/runtime/ployz.server";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { environmentLabel } from "#/modules/places/places";
import { firstRuntimeRows, OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { heldSealingKey } from "#/modules/sealing/awaited-key";
import { readSealingRecovery } from "#/modules/sealing/sealing-key.server";
import { Unavailable, Validation } from "#/server/public-error";
import { type BackupsOverview, type BackupTerms, type HeldVolumes, overviewOf, type PasskeyBackupApproval, type PasskeyBucketApproval } from "./backups";

const NO_RECOVERY_CODE = "Make a recovery code first: ployz recovery rotate.";

const unanswered = () => new Unavailable({ message: "Your servers didn't answer. Try again.", userFacing: true });
const refuse = (message: string) => new Validation({ message, userFacing: true });

const holders = Effect.fn("Backups.holders")(function* (organizationId: string) {
  const rows = yield* firstRuntimeRows(organizationId).pipe(Effect.orElseSucceed(() => null));
  const machines = rows?.machines.map(({ machine }) => machine) ?? [];
  return {
    cluster: heldSealingKey(machines.map((machine) => machine.runtime.sealing)),
    containers: rows?.containers ?? null,
    ids: machines.filter((machine) => machine.runtime.sealing?.kind === "held").map(({ id }): MachineId => id),
  };
});

const isNonEmpty = (ids: readonly MachineId[]): ids is readonly [MachineId, ...MachineId[]] => ids.length > 0;

const askHolder = Effect.fn("Backups.askHolder")(function* <A>(
  organizationId: string, ids: readonly MachineId[], call: (connected: PloyzSession, machine: MachineId) => Effect.Effect<A, PloyzSdkError>,
) {
  if (!isNonEmpty(ids)) return yield* unanswered();
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return yield* unanswered();
  const ask = ([machine, ...rest]: readonly [MachineId, ...MachineId[]]): Effect.Effect<A, PloyzSdkError> => call(opened.connected, machine).pipe(
    Effect.catch((error) => isNonEmpty(rest) && !refusedByClusterState(error) ? ask(rest) : Effect.fail(error)),
  );
  return yield* ask(ids).pipe(
    Effect.mapError((error) => refuse(refusalWords(error))),
  );
}, Effect.scoped);

const listFromAnyHolder = Effect.fn("Backups.listFromAnyHolder")(function* (organizationId: string, ids: readonly MachineId[]) {
  if (!isNonEmpty(ids)) return yield* unanswered();
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return yield* unanswered();
  const unlisted: ClusterBackups[] = [];
  return yield* Effect.raceAll(ids.map((machine) => opened.connected.listBucketBackups(machine, {}).pipe(
    Effect.flatMap((listed) => {
      if (listed.buckets.some(({ contents }) => contents.state === "read")) return Effect.succeed(listed);
      unlisted.push(listed);
      return Effect.fail(unanswered());
    }),
  ))).pipe(Effect.catch((error) => {
    const best = unlisted.find(({ buckets }) => buckets.length > 0) ?? unlisted[0];
    return best ? Effect.succeed(best) : Effect.fail(error);
  }));
}, Effect.scoped);

const failures = Effect.fn("Backups.failures")(function* (organizationId: string, ids: readonly MachineId[]) {
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return [];
  const answers = yield* Effect.forEach(ids, (machine) => opened.connected.listBucketBackups(machine, { without_backups: true }).pipe(
    Effect.timeout("5 seconds"),
    Effect.map(({ failed }) => failed ?? []),
    Effect.orElseSucceed(() => []),
  ), { concurrency: "unbounded" });
  return answers.flat();
}, Effect.scoped);

const heldVolumes = Effect.fn("Backups.heldVolumes")(function* (organizationId: string, containers: RuntimeView["containers"] | null) {
  if (containers === null) return null;
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return null;
  const { copies, unanswered: silent } = yield* opened.connected.observeCopies().pipe(Effect.timeout("5 seconds"));
  if (silent.length > 0) return null;
  const mounted = containers.flatMap(({ machine_id: server, resolved_spec: { volumes } }) => (volumes ?? []).flatMap(({ source }) =>
    source.kind === "provisioned" ? [{ server, dockerName: source.name, volumeOrigin: volumeOrigin(source.name, source.birth ?? null) }] : []));
  return { copies: copies.map(({ machine_id: server, name: dockerName }) => ({ server, dockerName })), mounted } satisfies HeldVolumes;
}, Effect.scoped);

export const readBackups = Effect.fn("Backups.read")(function* (actor: Actor, input: { readonly organizationSlug: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:read");
  const { ids, containers } = yield* holders(organization.id);
  return yield* Effect.all([
    heldVolumes(organization.id, containers).pipe(Effect.orElseSucceed(() => null)),
    listFromAnyHolder(organization.id, ids),
    failures(organization.id, ids).pipe(Effect.orElseSucceed(() => [])),
  ], { concurrency: "unbounded" }).pipe(
    Effect.map(([volumes, listed, failed]) => overviewOf(listed, [...listed.failed ?? [], ...failed], environmentLabel, volumes)),
    Effect.orElseSucceed((): BackupsOverview => ({ state: "unreachable" })),
  );
});

const termsOf = (cluster: string, listed: ClusterBackups): BackupTerms => ({
  cluster,
  generation: listed.generation,
  buckets: listed.buckets.map(({ place }) => place),
  backedUp: listed.backed_up,
});

export const readBackupTerms = Effect.fn("Backups.terms")(function* (actor: Actor, input: { readonly organizationSlug: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:read");
  const { cluster, ids } = yield* holders(organization.id);
  if (cluster === null) return yield* unanswered();
  const listed = yield* askHolder(organization.id, ids, (connected, machine) => connected.listBucketBackups(machine, { without_backups: true }));
  return termsOf(cluster, listed);
});

export const setBackupBucket = Effect.fn("Backups.setBucket")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly approval: PasskeyBucketApproval },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const recovery = yield* readSealingRecovery(organization.id).pipe(Effect.catchTag("NotFound", () => Effect.succeed(null)));
  if (recovery === null || recovery.backup === null) return yield* refuse(NO_RECOVERY_CODE);
  const { ids } = yield* holders(organization.id);
  const request = {
    approval: input.approval,
    key_copy: { from: "wrapped" as const, backup: recovery.backup, generation: recovery.generation },
  };
  const set = yield* askHolder(organization.id, ids, (connected, machine) => connected.setBackupBucket(machine, request));
  return { generation: set.generation, record: set.digest };
});

export const changeBackups = Effect.fn("Backups.change")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly approval: PasskeyBackupApproval },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const { cluster, ids } = yield* holders(organization.id);
  if (cluster === null) return yield* unanswered();
  return termsOf(cluster, yield* askHolder(organization.id, ids, (connected, machine) => connected.changeBackups(machine, { approval: input.approval }).pipe(
    Effect.andThen(connected.listBucketBackups(machine, { without_backups: true })),
  )));
});
