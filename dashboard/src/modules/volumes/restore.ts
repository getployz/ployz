import type { QueryClient } from "@tanstack/react-query";
import type { ConfigCommand, CopyTerms, EnvironmentRef, MachineId, OperationId, RestoreStaged, Signed, VolumeBirth } from "@ployz/sdk";
import { copyStep } from "@ployz/sdk/authority";
import { mountSetting, volumeNodePath } from "#/modules/config-store/setting-paths";
import { signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { type Approved, approvalTerms, signStep } from "#/modules/volumes/approval";

export type RestoreTerms = {
  readonly namespace: string;
  readonly machine: MachineId;
  readonly source: string;
  readonly sourceBirth: VolumeBirth | null;
  readonly into: string;
  readonly birth: VolumeBirth;
  readonly point: { readonly guid: string; readonly takenAtSeconds: number };
};

async function copyTerms(queryClient: QueryClient, organizationSlug: string, terms: RestoreTerms) {
  const copy: CopyTerms = {
    ...await approvalTerms(queryClient, organizationSlug),
    namespace: terms.namespace,
    machine: terms.machine,
    source: terms.source,
    point: terms.point.guid,
    taken_at: terms.point.takenAtSeconds * 1000,
    into: terms.into,
    birth: terms.birth,
  };
  if (terms.sourceBirth !== null) copy.source_birth = terms.sourceBirth;
  return copy;
}

export async function approvedRestore(queryClient: QueryClient, organizationSlug: string, terms: RestoreTerms): Promise<Approved<Signed>> {
  const copy = await copyTerms(queryClient, organizationSlug, terms);
  return { approval: await signStep(copyStep(copy)), expiresAt: copy.expires_at };
}

/** The Store command that stages `backup` as a new Volume named `name`; a retry writes the same command again. */
export function restoreBackupCommand(
  environment: EnvironmentRef,
  name: string,
  backup: { readonly origin: string; readonly manifest: string; readonly snappedAt: number },
  now = Date.now(),
): ConfigCommand {
  const nonce = Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("");
  return {
    command: "restore_backup",
    id: crypto.randomUUID(),
    environment,
    name,
    origin: backup.origin,
    manifest: backup.manifest,
    at: backup.snappedAt,
    made_at: now,
    nonce,
  };
}

/** The Copy step of a restore from the bucket, signed by the person's passkey. */
export async function approvedBackupRestore(
  queryClient: QueryClient,
  organizationSlug: string,
  staged: RestoreStaged,
  machine: MachineId,
  backup: { readonly origin: string; readonly manifest: string; readonly record: string; readonly guid: string; readonly snappedAt: number },
): Promise<Approved<Signed>> {
  const copy: CopyTerms = {
    ...await copyTerms(queryClient, organizationSlug, {
      namespace: staged.namespace,
      machine,
      source: staged.source,
      sourceBirth: null,
      into: staged.into,
      birth: staged.birth,
      point: { guid: backup.guid, takenAtSeconds: Math.floor(backup.snappedAt / 1000) },
    }),
    backup: { manifest: backup.manifest, record: backup.record },
    origin: backup.origin,
  };
  return { approval: await signStep(copyStep(copy)), expiresAt: copy.expires_at };
}

export async function restoreSignedWithProposal(queryClient: QueryClient, organizationSlug: string, terms: RestoreTerms, operation: OperationId): Promise<Signed> {
  const draft = copyStep({ ...await copyTerms(queryClient, organizationSlug, terms), operation });
  return { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow") };
}

export function undoRestoreCommand(environment: EnvironmentRef, staged: RestoreStaged, source: string): ConfigCommand {
  const mounts = staged.staged.filter((path) => path.endsWith(`.${mountSetting(source)}`));
  return {
    command: "batch",
    environment,
    commands: [volumeNodePath(staged.volume.name), ...mounts].map((path) => ({ command: "discard", environment, path, version: null })),
  };
}
