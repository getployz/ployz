import { formatRelativeTime } from "#/utils/relative-time";
import type { Backup, BackupBucket, BackupNowDone, BackupFailure, BackupTier, BackedUpVolume } from "./backups";

const TIERS = ["hourly", "daily", "weekly", "monthly"] as const satisfies readonly BackupTier[];

export const TIER_LABEL = {
  hourly: "Hourly",
  daily: "Daily",
  weekly: "Weekly",
  monthly: "Monthly",
} satisfies Record<BackupTier, string>;

export const BACKUP_NOW_TOAST = {
  started: "Backup started",
  already_running: "A backup is already running",
  up_to_date: "Already up to date",
} satisfies Record<BackupNowDone["state"], string>;

const day = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short" });
const clock = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" });
const moment = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });

export const keptUntil = (ms: number) => `kept until ${day.format(ms)}`;

export const backupHint = (backup: Backup) => `Checked at upload ${clock.format(backup.snappedAt)} · ${keptUntil(backup.keptUntil)}`;

export const backupMoment = (backup: Backup) => moment.format(backup.snappedAt);

export const lastBackupText = (backups: readonly Backup[], now: Date) => {
  const [latest] = backups;
  return latest === undefined ? null : `Last backup ${formatRelativeTime(new Date(latest.snappedAt), now)}`;
};

export const failureText = (failure: BackupFailure, now: Date) =>
  `Last try failed ${formatRelativeTime(new Date(failure.at), now)}: ${failure.reason}`;

export function bucketName(bucket: BackupBucket) {
  const url = new URL(bucket.url);
  const name = url.pathname.replace(/^\/+|\/+$/g, "");
  return { name: name === "" ? url.host : name, host: url.host };
}

export function byTier(backups: readonly Backup[]) {
  return TIERS.map((tier) => ({
    tier,
    backups: [...backups.filter((backup) => backup.tier === tier)].sort((a, b) => b.snappedAt - a.snappedAt),
  })).filter((group) => group.backups.length > 0);
}

export type VolumeStatus = { readonly label: string; readonly tone: "success" | "warning" | "outline" };

export function volumeStatus(volume: BackedUpVolume): VolumeStatus {
  if (volume.volume === null) {
    if (volume.backups.length === 0) return { label: "Deleted", tone: "outline" };
    const last = Math.max(...volume.backups.map((backup) => backup.keptUntil));
    return { label: `Deleted · ${keptUntil(last)}`, tone: "outline" };
  }
  if (volume.failure !== null) return { label: "Last backup failed", tone: "warning" };
  return volume.backups.length === 0 ? { label: "Not protected yet", tone: "warning" } : { label: "Backed up", tone: "success" };
}

export function restoredName(volume: string, backup: Backup, taken: ReadonlySet<string>) {
  const date = new Date(backup.snappedAt);
  const base = `${volume}-${String(date.getMonth() + 1).padStart(2, "0")}${String(date.getDate()).padStart(2, "0")}`;
  if (!taken.has(base)) return base;
  for (let n = 2; ; n += 1) {
    if (!taken.has(`${base}-${n}`)) return `${base}-${n}`;
  }
}
