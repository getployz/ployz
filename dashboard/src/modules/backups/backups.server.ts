import "@tanstack/react-start/server-only";
import type { BucketBackups, MachineId } from "@ployz/sdk";
import { Effect } from "effect";
import { refusalWords } from "#/modules/runtime/ployz.server";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { firstRuntimeRows, OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { rpcErrorCode } from "#/modules/runtime/ployz.server";
import { heldSealingKey } from "#/modules/sealing/awaited-key";
import { readSealingRecovery } from "#/modules/sealing/sealing-key.server";
import { Unavailable, Validation } from "#/server/public-error";
import { type BackedUpVolume, type BackupsOverview, type BucketTerms, type PasskeyBucketApproval, backupOf, bucketOf, withUnprotected } from "./backups";

const UNANSWERED = "Your servers didn't answer. Try again.";
const NO_RECOVERY_CODE = "Make a recovery code first: ployz recovery rotate.";

const refuse = (message: string) => new Validation({ message, userFacing: true });

const holders = Effect.fn("Backups.holders")(function* (organizationId: string) {
  const rows = yield* firstRuntimeRows(organizationId).pipe(Effect.orElseSucceed(() => null));
  const machines = rows?.machines.map(({ machine }) => machine) ?? [];
  return {
    cluster: heldSealingKey(machines.map((machine) => machine.runtime.sealing)),
    holders: machines.filter((machine) => machine.runtime.sealing?.kind === "held").map(({ id }): MachineId => id),
  };
});

type Listed = { readonly state: "no_bucket" } | { readonly state: "unreachable" } | { readonly state: "ready"; readonly listed: BucketBackups };

const listed = Effect.fn("Backups.listed")(function* (organizationId: string) {
  const { holders: asked } = yield* holders(organizationId);
  if (asked.length === 0) return { state: "unreachable" } satisfies Listed;
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") return { state: "unreachable" } satisfies Listed;
  const answers = asked.map((machine) => opened.connected.listBucketBackups(machine).pipe(
    Effect.map((answer): Listed => ({ state: "ready", listed: answer })),
    Effect.catch((error) => rpcErrorCode(error) === "not_found"
      ? Effect.succeed<Listed>({ state: "no_bucket" })
      : Effect.fail(error)),
  ));
  return yield* Effect.firstSuccessOf(answers).pipe(Effect.orElseSucceed((): Listed => ({ state: "unreachable" })));
}, Effect.scoped);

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
  return {
    state: "ready",
    bucket: bucketOf(read.listed),
    volumes: withUnprotected(read.listed.volumes.map((volume): BackedUpVolume => ({
      origin: volume.volume,
      name: null,
      environment: null,
      volume: null,
      backups: volume.backups.map(backupOf),
    })), []),
  } satisfies BackupsOverview;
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
