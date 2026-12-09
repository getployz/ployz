import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import type { ServerStatus } from "#/modules/machines/server-status";

/** How long Cloud waits for an Upgrade's outcome: longer than the upgrade worker's 15-minute cap. */
export const UPGRADE_OBSERVATION_LIMIT_MS = 20 * 60_000;

export const UPGRADE_OUTCOMES = ["queued", "running", "succeeded", "failed", "interrupted", "unknown", "skipped"] as const;
export type UpgradeOutcome = (typeof UPGRADE_OUTCOMES)[number];
export const UPGRADE_TRIGGERS = ["automatic", "manual"] as const;
export type UpgradeTrigger = (typeof UPGRADE_TRIGGERS)[number];
export const RELEASE_CHANNELS = ["stable", "beta"] as const;
export type ReleaseChannel = (typeof RELEASE_CHANNELS)[number];
export type FinalOutcome = Exclude<UpgradeOutcome, "queued" | "running" | "skipped">;
/** Why an attempt never started: the Server refused as busy, wasn't online, couldn't be reached, or an earlier Server in its Rollout failed. */
export const SKIP_REASONS = ["busy", "offline", "unreachable", "stopped"] as const;
export type SkipReason = (typeof SKIP_REASONS)[number];

/** The settings of an Organization without a settings row: automatic upgrades off (opt in), Stable releases. */
export const DEFAULT_SERVER_UPGRADE_SETTINGS = {
  automatic: false,
  channel: "stable",
} satisfies Omit<ServerUpgradeSettingsRow, "id">;

// The only forms a release is published in: `X.Y.Z` and `X.Y.Z-beta.N`.
const VERSION = /^(\d+)\.(\d+)\.(\d+)(?:-beta\.(\d+))?$/u;

function versionParts(version: string) {
  const match = VERSION.exec(version);
  if (match === null) return null;
  // A release sorts after every beta of it.
  return [match[1], match[2], match[3], match[4] ?? Infinity].map(Number);
}

/** Negative when `left` is older, zero when equal, positive when newer; null when either isn't a published version. */
export function compareVersions(left: string, right: string) {
  const a = versionParts(left);
  const b = versionParts(right);
  if (a === null || b === null) return null;
  const index = a.findIndex((part, at) => part !== b[at]);
  return index === -1 ? 0 : (a[index] ?? 0) - (b[index] ?? 0);
}

/** A Server runs a published version older than `release`. An unknown version is never behind: Cloud can't upgrade it. */
export function isBehind(version: string, release: string | null) {
  const order = release === null ? null : compareVersions(version, release);
  return order !== null && order < 0;
}

/** A Server runs `release` or newer. An unknown version is never current. */
export function isCurrent(version: string, release: string) {
  const order = compareVersions(version, release);
  return order !== null && order >= 0;
}

/** The release a Release Channel pointer names (`v0.2.2\n`), as Servers report versions (`0.2.2`). */
export function releaseFromPointer(text: string) {
  const version = text.trim().replace(/^v/u, "");
  return versionParts(version) === null ? null : version;
}

const FIRST_MINOR_LINE = 4;
const PRE_MINOR_LINES = "v0";

export function releaseLine(version: string) {
  const parts = versionParts(version);
  if (parts === null) return null;
  const [major, minor] = parts;
  if (major !== 0) return `v${major}`;
  return minor !== undefined && minor >= FIRST_MINOR_LINE ? `v0.${minor}` : PRE_MINOR_LINES;
}

/** Every release line a Server may be on, through the newest release's: `v0` and each `v0.N` from the first minor line. */
export function releaseLinesThrough(newest: string | null) {
  const parts = newest === null ? null : versionParts(newest);
  const [major, minor] = parts ?? [0, FIRST_MINOR_LINE];
  if (major !== 0) return [PRE_MINOR_LINES, `v${major}`];
  const lines = [PRE_MINOR_LINES];
  for (let at = FIRST_MINOR_LINE; at <= Math.max(minor ?? 0, FIRST_MINOR_LINE); at += 1) lines.push(`v0.${at}`);
  return lines;
}

/** The newest release on each Release Channel for each release line, and the newest release of all; null where unreadable. */
export type ChannelReleases = {
  readonly newest: string | null;
  readonly releases: Readonly<Record<ReleaseChannel, Readonly<Record<string, string | null>>>>;
};

export const ReleaseLine = Schema.String.check(Schema.isPattern(/^v\d{1,4}(?:\.\d{1,4})?$/u));

/** A Release Channel pointer: one release line's, or the unscoped stable one the new-major-line notice reads. */
export const ChannelPointer = Schema.Union([
  Schema.Struct({ channel: Schema.Literals(RELEASE_CHANNELS), line: ReleaseLine }),
  Schema.Struct({ channel: Schema.Literal("stable"), line: Schema.Null }),
]);
export type ChannelPointer = typeof ChannelPointer.Type;

/** The installer's unscoped pointer: the only place a newer major line shows. */
export const NEWEST_RELEASE = { channel: "stable", line: null } as const satisfies ChannelPointer;

export function newerReleaseLine(line: string | null, newest: string | null) {
  const newestLine = newest === null ? null : releaseLine(newest);
  if (line === null || newest === null || newestLine === null || newestLine === line) return null;
  const [major, minor] = versionParts(newest) ?? [];
  const running = line.slice(1).split(".").map(Number);
  const ahead = (major ?? 0) - (running[0] ?? 0) || ((minor ?? 0) - (running[1] ?? 0));
  return ahead > 0 ? { release: newest, name: `${major}.${minor}`, running: `${line.slice(1)}.x` } : null;
}

export const RequestServerUpgradeInput = Schema.Struct({
  organizationSlug: Schema.String,
  /** Upgrade on a Server page names it; Upgrade on the Servers page upgrades every Server behind. */
  machineId: Schema.NullOr(rustMachineIdSchema),
});
export type RequestServerUpgradeInput = typeof RequestServerUpgradeInput.Type;

/** What one save changes: the Release Channel, automatic upgrades, or both; a key left out stays as it is. */
export const ServerUpgradeSettingsChange = Schema.Struct({
  channel: Schema.optionalKey(Schema.Literals(RELEASE_CHANNELS).annotate({ description: "The Release Channel every Upgrade follows from now on: stable or beta. Leave it out to keep the current one" })),
  automatic: Schema.optionalKey(Schema.Boolean.annotate({ description: "true lets Servers behind the channel upgrade on their own, false stops that. Leave it out to keep it as it is" })),
});
export type ServerUpgradeSettingsChange = typeof ServerUpgradeSettingsChange.Type;

export const SetServerUpgradeSettingsInput = Schema.Struct({ organizationSlug: Schema.String, ...ServerUpgradeSettingsChange.fields });

/** The Org Store's view of the Organization's Server upgrade settings, keyed by Organization ID. */
export type ServerUpgradeSettingsRow = {
  readonly id: string;
  readonly automatic: boolean;
  readonly channel: ReleaseChannel;
};

export const serverUpgradeSettings = (rows: readonly ServerUpgradeSettingsRow[]) => ({
  automatic: rows[0]?.automatic ?? DEFAULT_SERVER_UPGRADE_SETTINGS.automatic,
  channel: rows[0]?.channel ?? DEFAULT_SERVER_UPGRADE_SETTINGS.channel,
});

/** A Server's latest Upgrade attempt, as the Server page reads it. */
export const LatestUpgrade = Schema.Struct({
  attemptId: Schema.String,
  outcome: Schema.Literals(UPGRADE_OUTCOMES),
  stage: Schema.NullOr(Schema.String),
  error: Schema.NullOr(Schema.String),
  fromVersion: Schema.String,
  targetVersion: Schema.NullOr(Schema.String),
  skipped: Schema.NullOr(Schema.Literals(SKIP_REASONS)),
  /** The Rollout run it belongs to; the attempts one Upgrade queued share it. */
  run: Schema.String,
  startedAt: Schema.String,
});
export type LatestUpgrade = typeof LatestUpgrade.Type;

export type ServerUpgradeLine =
  | { readonly kind: "queued"; readonly target: string | null }
  | { readonly kind: "upgrading"; readonly target: string | null }
  | {
    readonly kind: "failed";
    readonly target: string;
    readonly outcome: Exclude<FinalOutcome, "succeeded">;
    /** True only while the Server is observed online on the version it ran before. */
    readonly nothingChanged: boolean;
    /** The exact error for a failure; the stage reached otherwise. */
    readonly details: string | null;
    readonly canRetry: boolean;
  }
  /** The Upgrade never started on the Server, so nothing changed. */
  | { readonly kind: "skipped"; readonly target: string; readonly reason: SkipReason; readonly canRetry: boolean }
  | { readonly kind: "behind"; readonly release: string; readonly canUpgrade: boolean }
  /** Offline and behind while automatic upgrades are on: a later check picks it up. */
  | { readonly kind: "when-back"; readonly release: string }
  | null;

export type EndEvidence = { readonly stage: string | null; readonly error: string | null };

/**
 * What an attempt that ended keeps besides its outcome: nothing after a success, the stage a non-success stopped at,
 * and a failure's error too. The row, its PostHog event, and the Server page's details all read it.
 */
export function endEvidence(outcome: FinalOutcome, stage: string | null, error: string | null): EndEvidence {
  if (outcome === "succeeded") return { stage: null, error: null };
  return { stage, error: outcome === "failed" ? error : null };
}

/**
 * An attempt's outcome as Cloud reads it: a running attempt that has outlived the observation limit reads as
 * unknown, because Cloud stops waiting. Every reader and the hourly sweep measure it from `startedAt`.
 */
export const attemptState = (row: { readonly outcome: UpgradeOutcome; readonly startedAt: Date | string }, now: number): UpgradeOutcome =>
  row.outcome === "running" && now - new Date(row.startedAt).getTime() >= UPGRADE_OBSERVATION_LIMIT_MS ? "unknown" : row.outcome;

/** A queued attempt, or a running one still within the observation limit: the Organization's one Rollout is under way. */
const isLive = (row: LatestUpgrade, now: number) => {
  const state = attemptState(row, now);
  return state === "queued" || state === "running";
};

/** Whether any Server's latest attempt is queued or running: the Organization's Rollout is under way. */
export const rolloutRunning = (latest: readonly LatestUpgrade[], now: number) => latest.some((row) => isLive(row, now));

/**
 * The Server page's Upgrade line. `release` is the newest release on the Server's line. Upgrade and Try again wait
 * while `rolloutRunning`.
 */
export function serverUpgradeLine(input: {
  readonly version: string;
  readonly status: ServerStatus;
  readonly release: string | null;
  readonly latest: LatestUpgrade | null;
  readonly now: number;
  readonly automatic: boolean;
  readonly rolloutRunning: boolean;
}): ServerUpgradeLine {
  const { version, status, release, latest } = input;
  const outcome = latest === null ? undefined : attemptState(latest, input.now);
  const target = latest?.targetVersion ?? release;
  if (outcome === "queued" || outcome === "running") {
    const toward = isBehind(version, target) ? target : null;
    return outcome === "queued" ? { kind: "queued", target: toward } : { kind: "upgrading", target: toward };
  }

  const canRetry = status === "online" && !input.rolloutRunning;
  if (latest !== null && outcome !== undefined && outcome !== "succeeded" && target !== null) {
    // A Server that has since reached the target, by any route, has nothing left to report.
    const passed = compareVersions(version, target);
    if (passed === null || passed < 0) {
      if (outcome === "skipped") return { kind: "skipped", target, reason: latest.skipped ?? "busy", canRetry };
      const online = status === "online" || status === "building";
      return {
        kind: "failed",
        target,
        outcome,
        nothingChanged: online && latest.fromVersion !== "" && version === latest.fromVersion,
        details: details(endEvidence(outcome, latest.stage, latest.error)),
        canRetry,
      };
    }
  }
  if (release === null || !isBehind(version, release)) return null;
  if (status === "online") return { kind: "behind", release, canUpgrade: !input.rolloutRunning };
  return status === "offline" && input.automatic ? { kind: "when-back", release } : null;
}

/** Stages at and after the swap: a stop here may leave the new release half in place. */
const AFTER_SWAP = new Set(["activating", "restarting", "readiness"]);

type EndedAttempt = {
  /** Empty when the attempt predates daemon versions. */
  readonly fromVersion: string;
  readonly outcome: Exclude<FinalOutcome, "succeeded">;
  readonly stage: string | null;
  readonly error: string | null;
};

/** Where the Server was left, in the daemon's own terms: its failure text ends `; restored <v>` or `; restore failed: …`. */
export const whereLeft = ({ fromVersion, outcome, stage, error }: EndedAttempt) => {
  const unchanged = fromVersion === "" ? "Nothing changed" : `Still on ${fromVersion}`;
  const swapped = stage !== null && AFTER_SWAP.has(stage);
  switch (outcome) {
    case "failed": {
      const restored = error === null ? null : /; restored (\S+)$/.exec(error);
      if (restored) return `Rolled back to ${restored[1]}`;
      if (error?.includes("; restore failed:")) return "Couldn't roll back";
      return unchanged;
    }
    case "interrupted":
      return swapped ? "Stopped partway through" : unchanged;
    case "unknown":
      return "Stopped reporting partway through";
  }
};

/** Why an Upgrade never started on `name`, as one plain clause. */
export const skipReason = (reason: SkipReason, name: string) => {
  switch (reason) {
    case "busy":
      return `${name} was busy with another install or upgrade`;
    case "offline":
      return `${name} was offline`;
    case "unreachable":
      return `Ployz couldn't reach ${name}`;
    case "stopped":
      return "an earlier server in the same upgrade didn't finish";
  }
};

/**
 * What an attempt that needs a person says, in the Inbox and wherever else it shows: what happened to which release,
 * where the Server was left, and what to do next. Null for an attempt that needs nobody.
 */
export function upgradeProblem(attempt: {
  readonly name: string;
  readonly fromVersion: string;
  readonly targetVersion: string | null;
  readonly outcome: UpgradeOutcome;
  readonly stage: string | null;
  readonly error: string | null;
  readonly skipped: SkipReason | null;
}): { readonly severity: "destructive" | "warning"; readonly title: string; readonly body: string } | null {
  const { name, targetVersion, outcome } = attempt;
  const to = targetVersion === null ? "" : ` to ${targetVersion}`;
  switch (outcome) {
    case "queued":
    case "running":
    case "succeeded":
      return null;
    case "skipped": {
      const reason = attempt.skipped ?? "busy";
      if (reason === "stopped") return null;
      return {
        severity: "warning",
        title: `${name} didn't upgrade${to}`,
        body: `${capitalize(skipReason(reason, "it"))}, so nothing changed. ${reason === "offline" ? "Try again once it's back." : "Try again in a few minutes."}`,
      };
    }
    case "unknown":
      return {
        severity: "destructive",
        title: `${name} may not have upgraded${to}`,
        body: "It stopped reporting partway through. Check it's online, then open it to see which release it runs.",
      };
    case "failed":
    case "interrupted": {
      const left = whereLeft({ ...attempt, outcome });
      return {
        severity: "destructive",
        title: `${name} didn't upgrade${to}`,
        body: left === "Couldn't roll back" || left === "Stopped partway through"
          ? `${left}. Open it and show details before trying again.`
          : `${left}. Show details on the server, then try again.`,
      };
    }
  }
}

export const capitalize = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

const details = (evidence: EndEvidence) => evidence.error ?? evidence.stage ?? null;

export const newestAttempt = (latest: readonly LatestUpgrade[]) => latest.reduce<LatestUpgrade | null>((found, row) =>
  found === null || Date.parse(row.startedAt) > Date.parse(found.startedAt) ? row : found, null);

export type ServersUpgradeLine =
  | { readonly kind: "current"; readonly release: string }
  /** The Rollout under way: the Server it is on, its place in the Rollout's name order, and how many Servers it takes. */
  | { readonly kind: "upgrading"; readonly target: string; readonly server: string; readonly at: number; readonly total: number }
  | {
    readonly kind: "behind";
    readonly release: string;
    /** Some Server behind is online and idle, so an Upgrade has one to take. */
    readonly canUpgrade: boolean;
  }
  /** Only offline Servers are behind, and automatic upgrades pick them up once they're back. */
  | { readonly kind: "when-back"; readonly release: string }
  | null;

type ListedServer = { readonly id: string; readonly name: string; readonly version: string; readonly status: ServerStatus };

/**
 * The Servers page's top bar upgrade state. `latest` holds each Server's latest attempt by Machine ID; `servers` come
 * in name order, the order a Rollout takes them. A Server whose version is unknown is neither behind nor upgraded.
 */
export function serversUpgradeLine(input: {
  readonly servers: readonly ListedServer[];
  readonly release: string | null;
  readonly latest: Readonly<Record<string, LatestUpgrade>>;
  readonly now: number;
  readonly automatic: boolean;
}): ServersUpgradeLine {
  const { servers, release, latest, now } = input;
  const live = servers.flatMap((server) => {
    const row = latest[server.id];
    return row !== undefined && isLive(row, now) ? [{ server, row }] : [];
  });
  const current = live.find(({ row }) => attemptState(row, now) === "running") ?? live[0];
  if (current !== undefined) {
    const rollout = servers.flatMap(({ id }) => {
      const row = latest[id];
      return row !== undefined && row.run === current.row.run ? [row] : [];
    });
    return {
      kind: "upgrading",
      target: current.row.targetVersion ?? release ?? "",
      server: current.server.name,
      at: rollout.filter((row) => !isLive(row, now)).length + 1,
      total: rollout.length,
    };
  }

  if (release === null || servers.length === 0) return null;
  const behind = servers.filter(({ version }) => isBehind(version, release));
  if (behind.length === 0) {
    return servers.every(({ version }) => isCurrent(version, release)) ? { kind: "current", release } : null;
  }
  if (input.automatic && behind.every(({ status }) => status === "offline")) {
    return { kind: "when-back", release };
  }
  return { kind: "behind", release, canUpgrade: behind.some(({ status }) => status === "online") };
}

/** Each Server's Upgrade line on the Servers page, by Machine ID. */
export function serverUpgradeLines(input: {
  readonly servers: ReadonlyArray<{ readonly id: string; readonly version: string; readonly status: ServerStatus }>;
  readonly release: string | null;
  readonly latest: Readonly<Record<string, LatestUpgrade>>;
  readonly now: number;
  readonly automatic: boolean;
}): ReadonlyMap<string, ServerUpgradeLine> {
  const running = rolloutRunning(Object.values(input.latest), input.now);
  return new Map(input.servers.map(({ id, version, status }) => [id, serverUpgradeLine({
    version,
    status,
    release: input.release,
    latest: input.latest[id] ?? null,
    now: input.now,
    automatic: input.automatic,
    rolloutRunning: running,
  })]));
}
