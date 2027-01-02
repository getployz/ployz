import type { BucketPlace } from "@ployz/sdk";
import { formatRelativeTime } from "#/utils/relative-time";
import { type Backup, type BackupFailure, type BackupTier, type BackupVolume, samePlace } from "./backups";

const TIERS = ["hourly", "daily", "weekly", "monthly"] as const satisfies readonly BackupTier[];

export const TIER_LABEL = {
  hourly: "Hourly",
  daily: "Daily",
  weekly: "Weekly",
  monthly: "Monthly",
} satisfies Record<BackupTier, string>;

const day = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short" });
const clock = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const moment = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });

export const lastKeptUntil = (backups: readonly Backup[]) =>
  backups.length === 0 ? null : day.format(Math.max(...backups.map((backup) => backup.keptUntil)));

export const backupHint = (backup: Backup) => `Checked at upload ${clock.format(backup.snappedAt)} · kept until ${day.format(backup.keptUntil)}`;

export const backupMoment = (backup: Backup) => moment.format(backup.snappedAt);

export const bucketHost = (place: BucketPlace) => new URL(place.endpoint).host;

export const bucketLabel = (place: BucketPlace, all: readonly BucketPlace[]) =>
  all.filter(({ bucket }) => bucket === place.bucket).length > 1 ? `${place.bucket} (${bucketHost(place)})` : place.bucket;

export function byTier(backups: readonly Backup[]) {
  return TIERS.map((tier) => ({ tier, backups: backups.filter((backup) => backup.tier === tier) })).filter((group) => group.backups.length > 0);
}

export type VolumeStatus = { readonly label: string; readonly tone: "success" | "warning" | "outline" };

export const failureText = (failure: BackupFailure, now: Date) =>
  `Last try failed ${formatRelativeTime(new Date(failure.at), now)}: ${failure.reason}`;

export function volumeStatus({ bucket, unread, deleted, backups, failure }: BackupVolume): VolumeStatus {
  if (unread !== null) return { label: "Couldn't read", tone: "warning" };
  if (deleted) {
    const last = lastKeptUntil(backups);
    return { label: last === null ? "Deleted" : `Deleted · kept until ${last}`, tone: "outline" };
  }
  if (bucket === null) {
    const last = lastKeptUntil(backups);
    return { label: last === null ? "No backup" : `Old backups until ${last}`, tone: "outline" };
  }
  if (failure !== null) return { label: "Last backup failed", tone: "warning" };
  return backups.some((backup) => samePlace(backup.bucket, bucket)) ? { label: "Backed up", tone: "success" }
    : { label: "Starts within the hour", tone: "outline" };
}
