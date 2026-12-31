import "@tanstack/react-start/server-only";
import type { BornVolume, BucketBackups, EnvironmentRef, MachineId, VolumeListing } from "@ployz/sdk";
import { Effect, Fiber } from "effect";
import { readStore } from "#/modules/config-store/config-store.server";
import { namespaceEnvironments, owners } from "#/modules/config-store/store-lookup.server";
import type { Actor, Caller } from "#/modules/identity/actor";
import { refusedFor } from "#/modules/operations/operations.server";
import { landsIn } from "#/modules/policy/decide";
import { refusalWords } from "#/modules/machines/server-web-traffic.server";
import { requireAccess } from "#/modules/organization/access.server";
import { OPERATIONS } from "#/modules/operations/operations";
import { firstRuntimeRows, OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { rpcErrorCode } from "#/modules/runtime/ployz.server";
import { dockerVolumeName } from "#/modules/runtime/naming";
import { heldSealingKey } from "#/modules/sealing/awaited-key";
import { readSealingRecovery } from "#/modules/sealing/sealing-key.server";
import { NotFound, Unavailable, Validation } from "#/server/public-error";
import { type BackedUpVolume, type BackupNowDone, type BackupsOverview, type BucketTerms, type EligibleVolume, type PasskeyBucketApproval, type VolumeBackups, backupOf, bucketOf, eligibleVolumes, failureOf, withUnprotected } from "./backups";

export const BACK_UP_REQUIRES = OPERATIONS["volume.backup"].requires;

const UNANSWERED = "Your servers didn't answer. Try again.";
const NO_RECOVERY_CODE = "Make a recovery code first: ployz recovery rotate.";

const refuse = (message: string) => new Validation({ message, userFacing: true });

const holders = Effect.fn("Backups.holders")(function* (organizationId: string) {
  const rows = yield* firstRuntimeRows(organizationId).pipe(Effect.orElseSucceed(() => null));
  const machines = rows?.machines.map(({ machine }) => machine) ?? [];
  return {
    cluster: heldSealingKey(machines.map((machine) => machine.runtime.sealing)),
    holders: machines.filter((machine) => machine.runtime.sealing?.kind === "held").map(({ id }): MachineId => id),
    global: new Set(rows?.containers.filter((container) => container.resolved_spec.mode.mode === "global")
      .flatMap((container) => container.resolved_spec.volumes.flatMap(({ source }) => source.kind === "provisioned" ? [source.name] : []))),
  };
});

type Listed = { readonly state: "no_bucket" } | { readonly state: "unreachable" } | { readonly state: "ready"; readonly listed: BucketBackups; readonly global: ReadonlySet<string> };

const listed = Effect.fn("Backups.listed")(function* (organizationId: string) {
  const { holders: asked, global } = yield* holders(organizationId);
  if (asked.length === 0) return { state: "unreachable" } satisfies Listed;
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return { state: "unreachable" } satisfies Listed;
  const answers = yield* Effect.forEach(asked, (machine) => opened.connected.listBucketBackups(machine).pipe(
    Effect.map((answer): Listed => ({ state: "ready", listed: answer, global })),
    Effect.catch((error) => rpcErrorCode(error) === "not_found"
      ? Effect.succeed<Listed>({ state: "no_bucket" })
      : Effect.fail(error)),
    Effect.forkScoped,
  ));
  const first = yield* Effect.raceAll(answers.map((answer) => Fiber.join(answer).pipe(
    Effect.flatMap((read) => read.state === "ready" ? Effect.succeed(read) : Effect.fail(read)),
  ))).pipe(Effect.orElseSucceed(() => null));
  if (first === null) {
    const reads = yield* Effect.forEach(answers, (answer) => Fiber.join(answer).pipe(Effect.orElseSucceed(() => null)));
    return reads.find((read) => read !== null) ?? { state: "unreachable" } satisfies Listed;
  }
  if (answers.length === 1) return first;
  const every = yield* Effect.all(answers.map((answer) => Fiber.join(answer).pipe(Effect.timeout("5 seconds"), Effect.orElseSucceed(() => null))), { concurrency: "unbounded" });
  const failed = every.flatMap((answer) => answer?.state === "ready" ? answer.listed.failed ?? [] : []);
  return { ...first, listed: { ...first.listed, failed } };
}, Effect.scoped);

type Label = {
  readonly name: string;
  readonly environment: { readonly project: string; readonly environment: string } | null;
  readonly live: { readonly id: string; readonly name: string } | null;
};

export type LabeledNamespaceVolumes = {
  readonly named: ReadonlyMap<string, Label>;
  readonly eligible: readonly EligibleVolume[];
};

export function labelVolumesForNamespace(
  owned: { readonly namespace: string; readonly project: string; readonly environment: string; readonly trashed?: boolean },
  volumes: readonly VolumeListing[],
  everBorn: readonly BornVolume[],
  global: ReadonlySet<string>,
): LabeledNamespaceVolumes {
  const named = new Map<string, Label>();
  const environment = { project: owned.project, environment: owned.environment };
  if (owned.trashed === true) {
    for (const volume of everBorn) named.set(volume.origin, { name: volume.name, environment: null, live: null });
    for (const volume of volumes) {
      if (volume.origin !== undefined) named.set(volume.origin, { name: volume.name, environment: null, live: null });
    }
    return { named, eligible: [] };
  }
  const eligible = eligibleVolumes(owned.namespace, environment, volumes, global);
  for (const volume of everBorn) named.set(volume.origin, { name: volume.name, environment, live: null });
  for (const volume of volumes) {
    if (volume.origin !== undefined) named.set(volume.origin, { name: volume.name, environment, live: { id: volume.id, name: volume.name } });
  }
  return { named, eligible };
}

const labels = Effect.fn("Backups.labels")(function* (organizationId: string, global: ReadonlySet<string>) {
  const named = new Map<string, Label>();
  const eligible: EligibleVolume[] = [];
  for (const owned of yield* owners(organizationId)) {
    const environment = { project: owned.project, environment: owned.environment };
    const { volumes, ever_born: everBorn } = yield* readStore(organizationId, { query: "volumes", environment });
    const labeled = labelVolumesForNamespace(owned, volumes, everBorn, global);
    eligible.push(...labeled.eligible);
    for (const [origin, label] of labeled.named) named.set(origin, label);
  }
  return { named, eligible };
});

const hasRecoveryCode = (organizationId: string) =>
  readSealingRecovery(organizationId).pipe(
    Effect.map((recovery) => recovery.backup !== null),
    Effect.catchTag("NotFound", () => Effect.succeed(false)),
  );

export const readBackups = Effect.fn("Backups.read")(function* (actor: Actor, input: { readonly organizationSlug: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:read");
  const read = yield* listed(organization.id);
  if (read.state === "unreachable") return { state: "unreachable" } satisfies BackupsOverview;
  if (read.state === "no_bucket") return { state: "no_bucket", recoveryCode: yield* hasRecoveryCode(organization.id) } satisfies BackupsOverview;
  const { named, eligible } = yield* labels(organization.id, read.global);
  return {
    state: "ready",
    bucket: bucketOf(read.listed),
    volumes: withUnprotected(read.listed.volumes.map((volume): BackedUpVolume => {
      const label = named.get(volume.volume);
      return {
        origin: volume.volume,
        name: label?.name ?? null,
        environment: label?.environment ?? null,
        volume: label?.live === null || label?.environment === null || label === undefined ? null : { environment: label.environment, ...label.live },
        backups: volume.backups.map(backupOf),
        failure: failureOf(read.listed.failed, volume.volume),
      };
    }), eligible, read.listed.failed),
  } satisfies BackupsOverview;
});

const storedVolume = Effect.fn("Backups.storedVolume")(function* (organizationId: string, environment: EnvironmentRef, volumeId: string) {
  const { volumes } = yield* readStore(organizationId, { query: "volumes", environment });
  const found = volumes.find((volume) => volume.id === volumeId);
  if (found === undefined) return yield* new NotFound({ message: "That volume doesn't exist.", userFacing: true });
  return found;
});

export const readVolumeBackups = Effect.fn("Backups.readVolume")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "volumes:read");
  const volume = yield* storedVolume(organization.id, input.environment, input.volumeId);
  const read = yield* listed(organization.id);
  if (read.state !== "ready") return read satisfies VolumeBackups;
  const held = read.listed.volumes.find((backedUp) => backedUp.volume === volume.origin);
  return { state: "ready", bucket: bucketOf(read.listed), origin: volume.origin ?? null, backups: held?.backups.map(backupOf) ?? [], failure: failureOf(read.listed.failed, volume.origin) } satisfies VolumeBackups;
});

export const readBucketTerms = Effect.fn("Backups.bucketTerms")(function* (actor: Actor, input: { readonly organizationSlug: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const { cluster } = yield* holders(organization.id);
  if (cluster === null) return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
  const read = yield* listed(organization.id);
  if (read.state === "unreachable") return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
  return {
    cluster,
    generation: read.state === "ready" ? read.listed.bucket.generation + 1 : 1,
    recoveryCode: yield* hasRecoveryCode(organization.id),
  } satisfies BucketTerms;
});

export const setBackupBucket = Effect.fn("Backups.setBucket")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly approval: PasskeyBucketApproval },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "servers:operate");
  const recovery = yield* readSealingRecovery(organization.id).pipe(Effect.catchTag("NotFound", () => Effect.succeed(null)));
  if (recovery === null || recovery.backup === null) return yield* refuse(NO_RECOVERY_CODE);
  const { holders: asked } = yield* holders(organization.id);
  if (asked.length === 0) return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
  const opened = yield* (yield* OrganizationRuntime).open(organization.id);
  if (opened.status !== "connected") return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
  const request = {
    approval: input.approval,
    key_copy: { from: "wrapped" as const, backup: recovery.backup, generation: recovery.generation },
  };
  const set = yield* Effect.firstSuccessOf(asked.map((machine) => opened.connected.setBackupBucket(machine, request))).pipe(
    Effect.mapError((error) => refuse(refusalWords(error))),
  );
  return { generation: set.generation, record: set.digest };
}, Effect.scoped);

export const backUpVolume = Effect.fn("Backups.backUpVolume")(function* (organizationId: string, environment: EnvironmentRef, volumeId: string) {
  const volume = yield* storedVolume(organizationId, environment, volumeId);
  if (volume.origin === undefined || !volume.deployed) return yield* refuse("Deploy this volume before backing it up.");
  const { namespace } = yield* readStore(organizationId, { query: "namespace", environment });
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return yield* new Unavailable({ message: UNANSWERED, userFacing: true });
  const session = opened.connected;
  const [places] = yield* session.volumePlaces([{ name: volume.name, docker_volume: dockerVolumeName(namespace, volume.id) }]).pipe(
    Effect.mapError((error) => refuse(refusalWords(error))),
  );
  const writer = places?.machine ?? null;
  if (writer === null) return yield* refuse("No server is writing this volume right now.");
  const done: BackupNowDone = yield* session.backupNow(writer, volume.origin).pipe(Effect.mapError((error) => refuse(refusalWords(error))));
  return { name: volume.name, done };
}, Effect.scoped);

export const backUpNow = Effect.fn("Backups.now")(function* (
  actor: Actor,
  input: { readonly organizationSlug: string; readonly environment: EnvironmentRef; readonly volumeId: string },
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, BACK_UP_REQUIRES);
  return (yield* backUpVolume(organization.id, input.environment, input.volumeId)).done;
});

export const backupsOfVolume = Effect.fn("Backups.ofVolume")(function* (caller: Caller, namespace: string, name: string) {
  const organizationId = caller.organization.id;
  const lacking = refusedFor(caller, "volumes:read", landsIn((yield* namespaceEnvironments(organizationId)).get(namespace) ?? null));
  if (lacking !== null) return { state: "refused", refusal: lacking } as const;
  const owned = (yield* owners(organizationId)).find((row) => row.namespace === namespace);
  if (owned === undefined) return { state: "no_namespace" } as const;
  const environment = { project: owned.project, environment: owned.environment };
  const { volumes } = yield* readStore(organizationId, { query: "volumes", environment });
  const volume = volumes.find((candidate) => candidate.name === name);
  if (volume === undefined) return yield* new NotFound({ message: "That volume doesn't exist.", userFacing: true });
  const read = yield* listed(organizationId);
  if (read.state !== "ready") return read satisfies VolumeBackups;
  const held = read.listed.volumes.find((backedUp) => backedUp.volume === volume.origin);
  return { state: "ready", bucket: bucketOf(read.listed), origin: volume.origin ?? null, backups: held?.backups.map(backupOf) ?? [], failure: failureOf(read.listed.failed, volume.origin) } satisfies VolumeBackups;
});
