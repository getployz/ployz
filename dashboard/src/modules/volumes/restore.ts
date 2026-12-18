import type { QueryClient } from "@tanstack/react-query";
import type { ConfigCommand, CopyTerms, EnvironmentRef, MachineId, OperationId, RestoreStaged, Signed, VolumeBirth } from "@ployz/sdk";
import { mountSetting, volumeNodePath } from "#/modules/config-store/setting-paths";
import type { Approval, SessionOwner } from "#/modules/passkeys/browser-session";
import { type Approved, approvalTerms, approveStep, checkRestoreBirth, timedAt } from "#/modules/volumes/approval";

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
  checkRestoreBirth(terms.birth, terms.machine);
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

export async function approvedRestore(queryClient: QueryClient, organizationSlug: string, owner: SessionOwner | null, terms: RestoreTerms): Promise<Approved<Signed>> {
  const copy = await copyTerms(queryClient, organizationSlug, terms);
  const { copyStep } = await import("@ployz/sdk/authority");
  return { approval: await approveStep(owner, copy.cluster, (signer, at) => copyStep(timedAt(copy, at), signer)), expiresAt: copy.expires_at };
}

export function restoreBackupCommand(
  environment: EnvironmentRef,
  name: string,
  machine: MachineId,
  backup: { readonly origin: string; readonly manifest: string; readonly sizeLimit: number; readonly snappedAt: number },
  mounts?: { readonly replaces: string; readonly reviewed: number },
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
    bound: backup.sizeLimit,
    at: backup.snappedAt,
    made_at: now,
    nonce,
    machine,
    ...mounts,
  };
}

export async function approvedBackupRestore(
  queryClient: QueryClient,
  organizationSlug: string,
  staged: Pick<RestoreStaged, "namespace" | "source" | "into" | "birth">,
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
  const { copyStep } = await import("@ployz/sdk/authority");
  return { approval: await approveStep(null, copy.cluster, (signer, at) => copyStep(timedAt(copy, at), signer), "passkey"), expiresAt: copy.expires_at };
}

export async function restoreSignedWithProposal(
  queryClient: QueryClient, organizationSlug: string, owner: SessionOwner | null, terms: RestoreTerms, operation: OperationId,
): Promise<Approval<Signed>> {
  const copy = { ...await copyTerms(queryClient, organizationSlug, terms), operation };
  const { copyStep } = await import("@ployz/sdk/authority");
  return approveStep(owner, copy.cluster, (signer, at) => copyStep(timedAt(copy, at), signer));
}

export function undoRestoreCommand(environment: EnvironmentRef, staged: RestoreStaged, source: string): ConfigCommand {
  const mounts = staged.staged.filter((path) => path.endsWith(`.${mountSetting(source)}`));
  return {
    command: "batch",
    environment,
    commands: [volumeNodePath(staged.volume.name), ...mounts].map((path) => ({ command: "discard", environment, path, version: null })),
  };
}
