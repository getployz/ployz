import type { BucketApproval, BucketBackups, ListedBackup, VolumeListing } from "@ployz/sdk";
import { Schema } from "effect";
import { EnvironmentInput } from "#/modules/volumes/volume-inputs";
import { dockerVolumeName } from "#/modules/runtime/naming";

export const BackUpVolumeInput = Schema.Struct({ ...EnvironmentInput.fields, volumeId: Schema.NonEmptyString });

export type BackupTier = "hourly" | "daily" | "weekly" | "monthly";

export type Backup = {
  readonly manifest: string;
  readonly tier: BackupTier;
  readonly snappedAt: number;
  readonly keptUntil: number;
  readonly sizeLimit: number;
  readonly guid: string;
};

export type BackupBucket = {
  readonly url: string;
  readonly region: string;
  readonly generation: number;
  readonly record: string;
};

export type BackupEnvironment = { readonly project: string; readonly environment: string };

export type BackedUpVolume = {
  readonly origin: string;
  readonly name: string | null;
  readonly environment: BackupEnvironment | null;
  readonly volume: { readonly environment: { readonly project: string; readonly environment: string }; readonly id: string; readonly name: string } | null;
  readonly backups: readonly Backup[];
  readonly failure: BackupFailure | null;
};

export type BackupFailure = { readonly at: number; readonly reason: string };

export type EligibleVolume = { readonly origin: string; readonly environment: BackupEnvironment; readonly id: string; readonly name: string };

export function eligibleVolumes(namespace: string, environment: BackupEnvironment, volumes: readonly VolumeListing[], global: ReadonlySet<string>): EligibleVolume[] {
  if (namespace.startsWith("pv-")) return [];
  return volumes.flatMap((volume) => volume.origin === undefined || !volume.deployed || volume.storage.kind !== "provisioned" || volume.shared_writes
    || volume.mounts.length === 0 || global.has(dockerVolumeName(namespace, volume.id))
    ? []
    : [{ origin: volume.origin, environment, id: volume.id, name: volume.name }]);
}

export function withUnprotected(listed: readonly BackedUpVolume[], eligible: readonly EligibleVolume[], failed?: BucketBackups["failed"]): BackedUpVolume[] {
  const known = new Set(listed.map((volume) => volume.origin));
  return [...listed, ...eligible.filter((volume) => !known.has(volume.origin)).map((volume): BackedUpVolume => ({
    origin: volume.origin, name: volume.name, environment: volume.environment,
    volume: { environment: volume.environment, id: volume.id, name: volume.name }, backups: [], failure: failureOf(failed, volume.origin),
  }))];
}

export type BackupsOverview =
  | { readonly state: "no_bucket"; readonly recoveryCode: boolean }
  | { readonly state: "unreachable" }
  | { readonly state: "ready"; readonly bucket: BackupBucket; readonly volumes: readonly BackedUpVolume[] };

export type VolumeBackups =
  | { readonly state: "no_bucket" }
  | { readonly state: "unreachable" }
  | { readonly state: "ready"; readonly bucket: BackupBucket; readonly origin: string | null; readonly backups: readonly Backup[]; readonly failure: BackupFailure | null };

export type PasskeyBucketApproval = Extract<BucketApproval, { readonly passkey: unknown }>;

export type BucketTerms = {
  readonly cluster: string;
  readonly generation: number;
  readonly recoveryCode: boolean;
};

export type BackupNowDone =
  | { readonly state: "started"; readonly upload: number }
  | { readonly state: "already_running" }
  | { readonly state: "up_to_date"; readonly snapped: number };

export const backupOf = (listed: ListedBackup): Backup => ({
  manifest: listed.manifest,
  tier: listed.tier,
  snappedAt: listed.snapped * 1000,
  keptUntil: listed.kept_until * 1000,
  sizeLimit: listed.bound,
  guid: listed.guid,
});

export function failureOf(failed: BucketBackups["failed"], origin: string | undefined): BackupFailure | null {
  const found = failed?.find((failure) => failure.volume === origin);
  return found === undefined ? null : { at: found.at * 1000, reason: found.reason };
}

export const bucketOf = (listed: BucketBackups): BackupBucket => ({
  url: `${listed.bucket.endpoint.replace(/\/+$/, "")}/${listed.bucket.bucket}`,
  region: listed.bucket.region,
  generation: listed.bucket.generation,
  record: listed.record,
});
