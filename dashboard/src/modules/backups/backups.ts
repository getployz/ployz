import type { BackupApproval, BucketApproval, BucketContents, BucketPlace, ClusterBackups, FailedBackup, ListedBackup, NamedOrigin } from "@ployz/sdk";

export type BackupTier = "hourly" | "daily" | "weekly" | "monthly";

export type Backup = {
  readonly manifest: string;
  readonly tier: BackupTier;
  readonly snappedAt: number;
  readonly keptUntil: number;
  readonly bucket: BucketPlace;
};

export type BackupBucket = {
  readonly place: BucketPlace;
  readonly region: string | null;
  readonly problem: string | null;
  readonly backsUp: readonly string[];
  readonly backsUpDeleted: readonly NamedOrigin[];
};

export type BackupVolume = {
  readonly origin: string;
  readonly of: NamedOrigin | null;
  readonly environment: string | null;
  readonly bucket: BucketPlace | null;
  readonly unread: string | null;
  readonly deleted: boolean;
  readonly backups: readonly Backup[];
  readonly failure: BackupFailure | null;
};

export type BackupFailure = { readonly at: number; readonly reason: string };

export type HeldVolumes = {
  readonly copies: ReadonlyArray<{ readonly server: string; readonly dockerName: string }>;
  readonly mounted: ReadonlyArray<{ readonly server: string; readonly dockerName: string; readonly volumeOrigin: string }>;
};

export type BackupTerms = {
  readonly cluster: string;
  readonly generation: number;
  readonly buckets: readonly BucketPlace[];
  readonly backedUp: ReadonlyArray<{ readonly of: NamedOrigin; readonly bucket: BucketPlace }>;
};

export type BackupsOverview =
  | { readonly state: "unreachable" }
  | { readonly state: "ready"; readonly buckets: readonly BackupBucket[]; readonly volumes: readonly BackupVolume[] };

export type PasskeyBucketApproval = Extract<BucketApproval, { readonly passkey: unknown }>;
export type PasskeyBackupApproval = Extract<BackupApproval, { readonly passkey: unknown }>;

const backupOf = (bucket: BucketPlace, listed: ListedBackup): Backup => ({
  bucket,
  manifest: listed.manifest,
  tier: listed.tier,
  snappedAt: listed.snapped * 1000,
  keptUntil: listed.kept_until * 1000,
});

export const samePlace = (left: BucketPlace, right: BucketPlace) => left.endpoint === right.endpoint && left.bucket === right.bucket;

export const placeKey = (place: BucketPlace) => `${place.endpoint}${place.bucket}`;

const held = (contents: BucketContents) => contents.state === "read" ? contents.volumes : [];

const unreadIn = (contents: BucketContents) => contents.state === "read" ? contents.unread ?? [] : [];

function isDeleted({ volume, namespace, name }: NamedOrigin, { copies, mounted }: HeldVolumes) {
  if (mounted.some(({ volumeOrigin }) => volumeOrigin === volume)) return false;
  return copies.filter(({ dockerName }) => dockerName === `${namespace}_${name}` || dockerName === name)
    .every((copy) => mounted.some(({ server, dockerName }) => server === copy.server && dockerName === copy.dockerName));
}

function lastFailure(failed: readonly FailedBackup[], backups: readonly Backup[]): BackupFailure | null {
  const last = [...failed].sort((left, right) => right.at - left.at)[0];
  if (last === undefined || backups.some((backup) => backup.snappedAt > last.at * 1000)) return null;
  return { at: last.at * 1000, reason: last.reason };
}

export function overviewOf(listed: ClusterBackups, failed: readonly FailedBackup[], environmentLabel: (namespace: string) => string, volumes: HeldVolumes | null): BackupsOverview {
  const deleted = new Set(volumes === null ? [] : listed.named.filter((of) => isDeleted(of, volumes)).map(({ volume }) => volume));
  const allRead = listed.buckets.every(({ contents }) => contents.state === "read");
  const origins = new Set([
    ...listed.backed_up.map(({ of }) => of.volume),
    ...listed.buckets.flatMap(({ contents }) => held(contents).filter(({ backups }) => backups.length > 0).map(({ volume }) => volume)),
    ...listed.buckets.flatMap(({ contents }) => unreadIn(contents).map(({ volume }) => volume)),
  ]);
  return {
    state: "ready",
    buckets: listed.buckets.map(({ place, contents }) => {
      const backsUp = listed.backed_up.filter(({ bucket }) => samePlace(bucket, place)).map(({ of }) => of);
      return {
        place,
        region: contents.state === "read" ? contents.bucket.region : null,
        problem: contents.state === "unread" ? contents.why : null,
        backsUp: backsUp.filter(({ volume }) => !deleted.has(volume)).map(({ name }) => name),
        backsUpDeleted: backsUp.filter(({ volume }) => deleted.has(volume)),
      };
    }),
    volumes: [...origins].map((origin) => {
      const of = listed.named.find(({ volume }) => volume === origin) ?? null;
      const bucket = listed.backed_up.find(({ of }) => of.volume === origin)?.bucket ?? null;
      const backups = listed.buckets.flatMap(({ place, contents }) => held(contents).filter(({ volume }) => volume === origin)
        .flatMap(({ backups }) => backups.map((backup) => backupOf(place, backup))))
        .sort((left, right) => right.snappedAt - left.snappedAt);
      return {
        origin,
        of,
        environment: of === null ? null : environmentLabel(of.namespace),
        bucket,
        unread: listed.buckets.flatMap(({ place, contents }) => contents.state !== "unread"
          ? unreadIn(contents).filter(({ volume }) => volume === origin).map(({ why }) => why)
          : bucket !== null && samePlace(place, bucket) ? [contents.why] : [])[0] ?? null,
        deleted: deleted.has(origin),
        backups,
        failure: bucket === null ? null : lastFailure(
          failed.filter((failure) => failure.volume === origin && samePlace(failure.bucket, bucket)),
          backups.filter((backup) => samePlace(backup.bucket, bucket)),
        ),
      };
    }).filter(({ deleted, unread, backups }) => !deleted || !allRead || unread !== null || backups.length > 0),
  };
}
