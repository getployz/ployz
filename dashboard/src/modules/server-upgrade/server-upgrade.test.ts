import { describe, expect, it } from "vitest";
import {
  compareVersions,
  newerReleaseLine,
  releaseFromPointer,
  releaseLine,
  serverUpgradeLine,
  serverUpgradeLines,
  serversUpgradeLine,
  UPGRADE_OBSERVATION_LIMIT_MS,
  type LatestUpgrade,
  releaseLinesThrough,
  upgradeProblem,
} from "./server-upgrade";

describe("compareVersions", () => {
  it("orders the published forms as semver, a beta before its release", () => {
    expect(compareVersions("0.2.1", "0.2.2")).toBeLessThan(0);
    expect(compareVersions("0.10.0", "0.9.9")).toBeGreaterThan(0);
    expect(compareVersions("1.2.3", "1.2.3")).toBe(0);
    expect(compareVersions("1.2.3-beta.9", "1.2.3")).toBeLessThan(0);
    expect(compareVersions("1.2.3-beta.10", "1.2.3-beta.2")).toBeGreaterThan(0);
  });

  it("puts a beta behind its release and ahead of the release before", () => {
    expect(compareVersions("0.2.3-beta.1", "0.2.3")).toBeLessThan(0);
    expect(compareVersions("0.2.3-beta.1", "0.2.2")).toBeGreaterThan(0);
  });

  it("can't compare an unknown or unpublished version", () => {
    expect(compareVersions("", "0.2.2")).toBeNull();
    expect(compareVersions("0.2.2-rc.1", "0.2.2")).toBeNull();
    expect(compareVersions("v0.2.2", "0.2.2")).toBeNull();
  });
});

describe("Release Channel pointers", () => {
  it("read `vX.Y.Z` on one line", () => {
    expect(releaseFromPointer("v0.2.2\n")).toBe("0.2.2");
    expect(releaseFromPointer("v1.0.0-beta.3\n")).toBe("1.0.0-beta.3");
    expect(releaseFromPointer("<html>")).toBeNull();
    expect(releaseFromPointer("#!/bin/sh\n\nset -eu\n")).toBeNull();
  });

  it("are scoped to the Server's release line", () => {
    expect(releaseLine("0.2.1")).toBe("v0");
    expect(releaseLine("0.3.19")).toBe("v0");
    expect(releaseLine("0.4.0-beta.5")).toBe("v0.4");
    expect(releaseLine("0.5.2")).toBe("v0.5");
    expect(releaseLine("12.0.0-beta.1")).toBe("v12");
    expect(releaseLine("")).toBeNull();
  });
});

const NOW = Date.parse("2026-10-04T12:00:00.000Z");
const attempt = (overrides: Partial<LatestUpgrade> = {}): LatestUpgrade => ({
  attemptId: "a".repeat(32),
  outcome: "running",
  stage: null,
  error: null,
  fromVersion: "0.2.1",
  targetVersion: "0.2.2",
  skipped: null,
  run: "run-1",
  startedAt: new Date(NOW - 60_000).toISOString(),
  ...overrides,
});
const line = (input: Partial<Parameters<typeof serverUpgradeLine>[0]> = {}) => serverUpgradeLine({
  version: "0.2.1", status: "online", release: "0.2.2", latest: null, now: NOW,
  automatic: true, rolloutRunning: false, ...input,
});

describe("serverUpgradeLine", () => {
  it("offers the release only to an online, idle Server running an older one", () => {
    expect(line()).toEqual({ kind: "behind", release: "0.2.2", canUpgrade: true });
    expect(line({ version: "0.2.2" })).toBeNull();
    expect(line({ version: "0.2.3" })).toBeNull();
    expect(line({ status: "building" })).toBeNull();
    expect(line({ status: "offline", automatic: false })).toBeNull();
    expect(line({ status: "unknown" })).toBeNull();
    expect(line({ release: null })).toBeNull();
  });

  it("says an offline Server behind upgrades when it's back, while automatic upgrades are on", () => {
    expect(line({ status: "offline" })).toEqual({ kind: "when-back", release: "0.2.2" });
    expect(line({ status: "offline", version: "0.2.2" })).toBeNull();
  });

  it("offers neither Upgrade nor Try again while a rollout runs", () => {
    expect(line({ rolloutRunning: true })).toEqual({ kind: "behind", release: "0.2.2", canUpgrade: false });
    expect(line({ rolloutRunning: true, latest: attempt({ outcome: "failed", error: "boom" }) })).toMatchObject({ kind: "failed", canRetry: false });
  });

  it("offers nothing when the Server's version is unknown", () => {
    expect(line({ version: "" })).toBeNull();
  });

  it("reads a running attempt as upgrading", () => {
    expect(line({ latest: attempt() })).toEqual({ kind: "upgrading", target: "0.2.2" });
    expect(line({ latest: attempt({ targetVersion: null }) })).toEqual({ kind: "upgrading", target: "0.2.2" });
  });

  it("reads a queued attempt as queued however long its Rollout takes to reach it", () => {
    expect(line({ latest: attempt({ outcome: "queued" }) })).toEqual({ kind: "queued", target: "0.2.2" });
    const long = attempt({ outcome: "queued", startedAt: new Date(NOW - 2 * UPGRADE_OBSERVATION_LIMIT_MS).toISOString() });
    expect(line({ latest: long })).toEqual({ kind: "queued", target: "0.2.2" });
  });

  it("says why an attempt that never started didn't, and offers Try again", () => {
    expect(line({ latest: attempt({ outcome: "skipped", skipped: "busy" }) }))
      .toEqual({ kind: "skipped", target: "0.2.2", reason: "busy", canRetry: true });
    expect(line({ latest: attempt({ outcome: "skipped", skipped: "offline" }), status: "offline" }))
      .toEqual({ kind: "skipped", target: "0.2.2", reason: "offline", canRetry: false });
    expect(line({ latest: attempt({ outcome: "skipped", skipped: "busy" }), version: "0.2.2" })).toBeNull();
  });

  it("never reads as upgrading to a release older than or equal to the one the Server runs", () => {
    expect(line({ version: "0.4.0", release: "0.4.1", latest: attempt({ targetVersion: "0.3.19" }) }))
      .toEqual({ kind: "upgrading", target: null });
    expect(line({ version: "0.4.1", release: "0.4.1", latest: attempt({ outcome: "queued", targetVersion: "0.4.1" }) }))
      .toEqual({ kind: "queued", target: null });
  });

  it("says a failed Upgrade changed nothing only while the Server is online on its previous version", () => {
    const failed = attempt({ outcome: "failed", stage: "readiness", error: "readiness timed out; restored 0.2.1" });
    expect(line({ latest: failed })).toEqual({
      kind: "failed", target: "0.2.2", outcome: "failed", nothingChanged: true, details: "readiness timed out; restored 0.2.1", canRetry: true,
    });
    expect(line({ latest: failed, status: "offline" })).toMatchObject({ nothingChanged: false, canRetry: false });
    expect(line({ latest: failed, version: "0.2.0" })).toMatchObject({ nothingChanged: false });
    expect(line({ latest: failed, status: "building" })).toMatchObject({ nothingChanged: true, canRetry: false });
  });

  it("shows the stage reached for interrupted and unknown outcomes", () => {
    expect(line({ latest: attempt({ outcome: "interrupted", stage: "restarting" }) })).toMatchObject({ kind: "failed", details: "restarting" });
    expect(line({ latest: attempt({ outcome: "unknown", stage: "readiness" }) })).toMatchObject({ kind: "failed", details: "readiness" });
    expect(line({ latest: attempt({ outcome: "unknown", stage: null }) })).toMatchObject({ kind: "failed", details: null });
  });

  it("reads an attempt still running after the observation limit as unknown", () => {
    const stale = attempt({ stage: "restarting", startedAt: new Date(NOW - UPGRADE_OBSERVATION_LIMIT_MS).toISOString() });
    expect(line({ latest: stale })).toMatchObject({ kind: "failed", details: "restarting", canRetry: true });
  });

  it("drops a failure the Server has since moved past", () => {
    expect(line({ latest: attempt({ outcome: "failed", error: "boom" }), version: "0.2.2" })).toBeNull();
  });

  it("names the release when the failed request never resolved a target", () => {
    expect(line({ latest: attempt({ outcome: "failed", targetVersion: null, error: "no release" }) }))
      .toMatchObject({ kind: "failed", target: "0.2.2" });
  });

  it("is quiet after a success", () => {
    expect(line({ latest: attempt({ outcome: "succeeded" }), version: "0.2.2" })).toBeNull();
  });
});

describe("serversUpgradeLine", () => {
  const servers = (...versions: string[]) => versions.map((version, at) => ({
    id: String(at + 1), name: `web-${at + 1}`, version, status: "online" as const,
  }));
  const servers4 = servers("0.2.2", "0.2.1", "0.2.1", "0.2.1");
  const summary = (input: Partial<Parameters<typeof serversUpgradeLine>[0]> = {}) => serversUpgradeLine({
    servers: servers4, release: "0.2.2", latest: {}, now: NOW, automatic: true, ...input,
  });
  const at = (ago: number, overrides: Partial<LatestUpgrade> = {}) =>
    attempt({ startedAt: new Date(NOW - ago).toISOString(), ...overrides });

  it("says every Server is current", () => {
    expect(summary({ servers: servers("0.2.2", "0.2.2") })).toEqual({ kind: "current", release: "0.2.2" });
    expect(summary({ servers: servers("0.2.2", "0.2.3") })).toEqual({ kind: "current", release: "0.2.2" });
  });

  it("names the Server a Rollout is on and its place among the Servers the Rollout takes", () => {
    const latest = {
      "1": at(600_000, { outcome: "succeeded", run: "earlier" }),
      "2": at(60_000, { outcome: "succeeded" }),
      "3": at(30_000),
      "4": at(90_000, { outcome: "queued" }),
    };
    expect(summary({ latest })).toEqual({ kind: "upgrading", target: "0.2.2", server: "web-3", at: 2, total: 3 });
    expect(summary({ latest: { ...latest, "3": at(30_000, { outcome: "succeeded" }), "4": at(10_000) } }))
      .toEqual({ kind: "upgrading", target: "0.2.2", server: "web-4", at: 3, total: 3 });
  });

  it("reads a Rollout whose attempts are all queued as starting on its first Server", () => {
    const latest = { "2": at(1_000, { outcome: "queued" }), "3": at(1_000, { outcome: "queued" }) };
    expect(summary({ latest })).toEqual({ kind: "upgrading", target: "0.2.2", server: "web-2", at: 1, total: 2 });
  });

  it("says nothing of a count for one Server", () => {
    expect(summary({ latest: { "2": at(1_000) } })).toMatchObject({ server: "web-2", at: 1, total: 1 });
  });

  it("stops reading a running attempt as the rollout after the observation limit", () => {
    const stale = attempt({ startedAt: new Date(NOW - UPGRADE_OBSERVATION_LIMIT_MS).toISOString() });
    expect(summary({ latest: { "2": stale } })).toMatchObject({ kind: "behind" });
  });

  it("offers Upgrade while Servers are behind, whether or not some have upgraded", () => {
    expect(summary({ servers: servers("0.2.1", "0.2.0", "") })).toEqual({ kind: "behind", release: "0.2.2", canUpgrade: true });
    expect(summary()).toEqual({ kind: "behind", release: "0.2.2", canUpgrade: true });
    // Cloud can't upgrade a Server whose version is unknown, nor say it runs the release.
    expect(summary({ servers: servers("") })).toBeNull();
  });

  it("waits for offline Servers to come back, while automatic upgrades are on and only they are behind", () => {
    const offline = [
      { id: "1", name: "web-1", version: "0.2.2", status: "online" as const },
      { id: "2", name: "web-2", version: "0.2.1", status: "offline" as const },
    ];
    expect(summary({ servers: offline })).toEqual({ kind: "when-back", release: "0.2.2" });
    expect(summary({ servers: offline, automatic: false })).toMatchObject({ kind: "behind", canUpgrade: false });
    expect(summary({ servers: [...offline, { id: "3", name: "web-3", version: "0.2.1", status: "building" }] }))
      .toMatchObject({ kind: "behind", canUpgrade: false });
  });

  it("reads Servers ahead of the release, on a beta, as current", () => {
    expect(summary({ servers: servers("0.2.3-beta.1", "0.2.2") })).toMatchObject({ kind: "current", release: "0.2.2" });
    expect(summary({ servers: servers("0.2.3-beta.1", "0.2.3"), release: "0.2.3" })).toMatchObject({ kind: "behind" });
  });

  it("says nothing until the release is known, or with no Servers", () => {
    expect(summary({ release: null })).toBeNull();
    expect(summary({ servers: [] })).toBeNull();
  });
});

describe("newerReleaseLine", () => {
  it("names the unscoped stable release only when its major line is newer than the Servers'", () => {
    expect(newerReleaseLine("v0", "1.0.0")).toEqual({ release: "1.0.0", name: "1.0", running: "0.x" });
    expect(newerReleaseLine("v1", "3.2.0")).toEqual({ release: "3.2.0", name: "3.2", running: "1.x" });
    expect(newerReleaseLine("v0", "0.3.0")).toBeNull();
    expect(newerReleaseLine("v0.4", "0.4.2")).toBeNull();
    expect(newerReleaseLine("v0.4", "0.5.0")).toEqual({ release: "0.5.0", name: "0.5", running: "0.4.x" });
    expect(newerReleaseLine("v0.4", "0.3.19")).toBeNull();
    expect(newerReleaseLine("v1", "0.9.0")).toBeNull();
    expect(newerReleaseLine(null, "1.0.0")).toBeNull();
    expect(newerReleaseLine("v0", null)).toBeNull();
  });
});

describe("serverUpgradeLines", () => {
  const fleet = [
    { id: "current", version: "0.2.2", status: "online" as const },
    { id: "behind", version: "0.2.1", status: "online" as const },
    { id: "away", version: "0.2.1", status: "offline" as const },
    { id: "broke", version: "0.2.1", status: "online" as const },
  ];
  const failed = attempt({ attemptId: "f".repeat(32), outcome: "failed", error: "boom" });
  const rows = (input: Partial<Parameters<typeof serverUpgradeLines>[0]> = {}) => Object.fromEntries(serverUpgradeLines({
    servers: fleet, release: "0.2.2", latest: { broke: failed }, now: NOW, automatic: true, ...input,
  }));

  it("gives each Server its own line", () => {
    expect(rows()).toEqual({
      current: null,
      behind: { kind: "behind", release: "0.2.2", canUpgrade: true },
      away: { kind: "when-back", release: "0.2.2" },
      broke: expect.objectContaining({ kind: "failed", target: "0.2.2", canRetry: true }),
    });
  });

  it("reads each Server a Rollout queued as queued, and the rest as they were", () => {
    const queued = attempt({ attemptId: "c".repeat(32), outcome: "queued" });
    expect(rows({ latest: { behind: queued, broke: queued } })).toEqual({
      current: null,
      behind: { kind: "queued", target: "0.2.2" },
      away: { kind: "when-back", release: "0.2.2" },
      broke: { kind: "queued", target: "0.2.2" },
    });
  });

  it("holds Upgrade on every row while one Server's attempt runs", () => {
    expect(rows({ latest: { current: attempt({ outcome: "running" }) } })).toMatchObject({
      current: { kind: "upgrading" },
      behind: { kind: "behind", canUpgrade: false },
    });
  });
});

describe("releaseLinesThrough", () => {
  it("lists every line a Server may be on, through the newest release's", () => {
    expect(releaseLinesThrough("0.6.1")).toEqual(["v0", "v0.4", "v0.5", "v0.6"]);
    expect(releaseLinesThrough("0.3.19")).toEqual(["v0", "v0.4"]);
    expect(releaseLinesThrough(null)).toEqual(["v0", "v0.4"]);
    expect(releaseLinesThrough("1.2.0")).toEqual(["v0", "v1"]);
  });
});

describe("upgradeProblem", () => {
  const ended = (overrides: Partial<Parameters<typeof upgradeProblem>[0]>) => upgradeProblem({
    name: "web-1", fromVersion: "0.4.1", targetVersion: "0.4.2", outcome: "failed", stage: null, error: null, skipped: null, ...overrides,
  });

  it("says what happened to which release and what to do next", () => {
    expect(ended({ error: "readiness timed out; restored 0.4.1" })).toEqual({
      severity: "destructive",
      title: "web-1 didn't upgrade to 0.4.2",
      body: "Rolled back to 0.4.1. Show details on the server, then try again.",
    });
    expect(ended({ error: "x; restore failed: y" })?.body).toBe("Couldn't roll back. Open it and show details before trying again.");
    expect(ended({ outcome: "unknown" })?.title).toBe("web-1 may not have upgraded to 0.4.2");
    expect(ended({ outcome: "skipped", skipped: "busy" })).toEqual({
      severity: "warning",
      title: "web-1 didn't upgrade to 0.4.2",
      body: "It was busy with a build or another upgrade, so nothing changed. Try again in a few minutes.",
    });
    expect(ended({ outcome: "skipped", skipped: "offline" })?.body).toBe("It was offline, so nothing changed. Try again once it's back.");
  });

  it("needs nobody for an attempt under way, a success, or one an earlier failure stopped", () => {
    expect(ended({ outcome: "queued" })).toBeNull();
    expect(ended({ outcome: "running" })).toBeNull();
    expect(ended({ outcome: "succeeded" })).toBeNull();
    expect(ended({ outcome: "skipped", skipped: "stopped" })).toBeNull();
  });
});
