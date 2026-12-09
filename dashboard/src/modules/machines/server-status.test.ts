import { describe, expect, it } from "vitest";
import { isBuilding, offlineServers, serverListState, serverStatus, sortServers, unconfirmedServers, upgradeStatus } from "./server-status";

describe("serverStatus", () => {
  it("reads membership as one word, and a suspect Server as online", () => {
    expect(serverStatus({ membership: "up", building: false, unanswered: false, degraded: null })).toBe("online");
    expect(serverStatus({ membership: "suspect", building: false, unanswered: false, degraded: null })).toBe("online");
    expect(serverStatus({ membership: "up", building: true, unanswered: false, degraded: null })).toBe("building");
    expect(serverStatus({ membership: "down", building: false, unanswered: false, degraded: null })).toBe("offline");
    expect(serverStatus({ membership: "unknown", building: false, unanswered: false, degraded: null })).toBe("unknown");
    expect(serverStatus({ membership: "a-later-engine-state", building: false, unanswered: false, degraded: null })).toBe("unknown");
  });

  it("reads a Server whose storage hangs as degraded only while it is up, and still reachable", () => {
    const degraded = { subsystem: "storage", sinceMs: 0 } as const;
    expect(serverStatus({ membership: "up", building: false, unanswered: false, degraded })).toBe("degraded");
    expect(serverStatus({ membership: "up", building: true, unanswered: false, degraded })).toBe("degraded");
    expect(upgradeStatus("degraded", true)).toBe("building");
    expect(upgradeStatus("degraded", false)).toBe("degraded");
    expect(serverStatus({ membership: "suspect", building: false, unanswered: false, degraded })).toBe("degraded");
    expect(serverStatus({ membership: "down", building: false, unanswered: false, degraded })).toBe("offline");
    expect(serverStatus({ membership: "up", building: false, unanswered: true, degraded })).toBe("offline");
    expect(serverStatus({ membership: "unknown", building: false, unanswered: false, degraded })).toBe("unknown");
    expect(unconfirmedServers([
      { id: "a", membership: "up", unanswered: false },
      { id: "b", membership: "down", unanswered: false },
    ])).toEqual(new Set(["b"]));
  });

  it("reads a Server whose daemon stopped answering as offline, though gossip still reads it up", () => {
    expect(serverStatus({ membership: "up", building: false, unanswered: true, degraded: null })).toBe("offline");
    expect(serverStatus({ membership: "up", building: true, unanswered: true, degraded: null })).toBe("offline");
    expect(serverStatus({ membership: "up", building: false, unanswered: false, degraded: null })).toBe("online");
    // So what its containers last reported reads as unconfirmed, never as Crashed.
    expect(offlineServers([
      { id: "a", membership: "up", unanswered: false },
      { id: "b", membership: "up", unanswered: true },
    ])).toEqual(new Set(["b"]));
  });
});

describe("isBuilding", () => {
  it("reads a current daemon's building, and an older daemon's count of running builds", () => {
    expect(isBuilding({ building: true })).toBe(true);
    expect(isBuilding({ building: false })).toBe(false);
    expect(isBuilding({ running_builds: 2 })).toBe(true);
    expect(isBuilding({ running_builds: 0 })).toBe(false);
    expect(isBuilding({})).toBe(false);
  });
});

describe("sortServers", () => {
  it("puts Servers that need someone first, then sorts by name", () => {
    const sorted = sortServers([
      { name: "hel-10", status: "online" as const },
      { name: "hel-3", status: "building" as const },
      { name: "hel-2", status: "online" as const },
      { name: "hel-5", status: "unknown" as const },
      { name: "hel-4", status: "offline" as const },
      { name: "hel-6", status: "degraded" as const },
    ]);
    expect(sorted.map((server) => server.name)).toEqual(["hel-4", "hel-5", "hel-6", "hel-2", "hel-3", "hel-10"]);
  });
});

describe("serverListState", () => {
  it("keeps the last observation only while there is one to show", () => {
    expect(serverListState("connecting", 0, false)).toBe("loading");
    expect(serverListState("observed", 0, false)).toBe("live");
    expect(serverListState("no_connection", 0, false)).toBe("live");
    expect(serverListState("unavailable", 3, false)).toBe("stale");
    expect(serverListState("unavailable", 0, false)).toBe("unreachable");
    expect(serverListState("unreachable", 0, false)).toBe("unreachable");
  });

  it("reads an incomplete observation as uncertain, never as Servers gone", () => {
    expect(serverListState("observed", 3, true)).toBe("stale");
    expect(serverListState("observed", 0, true)).toBe("unreachable");
  });
});
