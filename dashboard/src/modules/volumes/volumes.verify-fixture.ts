import { readFileSync } from "node:fs";
import { FOURS, NORMAL, ONES, TWOS } from "#/modules/metrics/metrics.verify-fixture";
import type { ListedSnapshot, Placed, Places } from "@ployz/sdk";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";

const GB = 1e9;

const id = (hex: string) => Schema.decodeUnknownSync(rustMachineIdSchema)(hex);
const MACHINES = { "fra-1": id(NORMAL), "fra-2": id(ONES), "syd-1": id(TWOS), "ams-1": id(FOURS) };

const mirror = (server: keyof typeof MACHINES, kind: Placed["kind"], state: string, tone: Placed["tone"], size: number | null, readyWhen: string | null = null): Placed => ({
  mirror: `pg-data-${server}`, server, machine: MACHINES[server], slot: String(8_000_000_000 + Object.keys(MACHINES).indexOf(server)),
  newest_unix_seconds: Math.floor(Date.now() / 1000) - 360, state, tone, kind, size_bytes: size, ready_when: readyWhen,
});

const LIVE = mirror("syd-1", "live", "Live · 6 min old", "good", 4.4 * GB);

const USAGE = { used_bytes: 4.4 * GB, snapshot_bytes: 0.042 * GB, limit_bytes: 8 * GB, running: "postgres", written_bytes: 0.31 * GB };

const base: Places = {
  server: "fra-1",
  machine: MACHINES["fra-1"],
  in_use: "postgres",
  usage: USAGE,
  warning: null,
  mirrors: [LIVE],
  not_in_use: [],
  silent: [],
  handed_to: null,
};

export function verifyPlaces(scenario: string): Places {
  switch (scenario) {
    case "copying":
      return { ...base, mirrors: [LIVE, mirror("ams-1", "copying", "Copying 1.8 GB of 4.4 GB", "change", 1.8 * GB)] };
    case "lagging":
      return { ...base, mirrors: [mirror("syd-1", "lagging", "Lagging · 52 min old", "bad", 4.1 * GB), mirror("ams-1", "lagging", "Lagging: no room on ams-1", "bad", 2.2 * GB)] };
    case "silent":
      return { ...base, mirrors: [LIVE, mirror("fra-2", "not_answering", "Not answering", "bad", null)], silent: [{ server: "fra-2", why: "is down or hasn't joined yet" }] };
    case "not-ready":
      return { ...base, mirrors: [mirror("syd-1", "not_ready", "Not ready to take over", "change", 4.4 * GB, "next pull within 15 min")] };
    case "unprotected":
      return { ...base, mirrors: [] };
    case "full":
      return { ...base, usage: { used_bytes: 0.93 * GB, snapshot_bytes: 0.01 * GB, limit_bytes: GB, running: "postgres", written_bytes: 0.31 * GB }, warning: "Nearly full: 930 MB of 1 GB", mirrors: [] };
    case "home-down":
      return { ...base, server: null, machine: null, in_use: null, usage: null,
        mirrors: [LIVE], silent: [{ server: "fra-1", why: "is down or hasn't joined yet" }] };
    case "handed-down":
      return { ...base, server: null, machine: null, in_use: null, usage: null, mirrors: [],
        not_in_use: [{ server: "fra-1", why: "postgres moved to syd-1" }], silent: [{ server: "syd-1", why: "is down or hasn't joined yet" }],
        handed_to: { server: "syd-1", machine: MACHINES["syd-1"], answering: false } };
    case "not-in-use":
      return { ...base, server: null, machine: null, in_use: null, usage: null, mirrors: [], not_in_use: [{ server: "fra-1", why: "read-only; no Server writes it" }] };
    default:
      return base;
  }
}

export function verifySnapshots(now: number): ListedSnapshot[] {
  const at = (minutesAgo: number) => Math.floor(now / 60_000) * 60 - minutesAgo * 60;
  return [
    { snapshot: "hourly-11", guid: "1", kind: "hourly", created_unix_seconds: at(14), used_bytes: 84e6 },
    { snapshot: "asked-142-web", guid: "2", kind: "asked", created_unix_seconds: at(52), used_bytes: 18e6 },
    { snapshot: "hourly-10", guid: "3", kind: "hourly", created_unix_seconds: at(74), used_bytes: 96e6 },
    { snapshot: "before_deploy-141", guid: "4", kind: "before_deploy", created_unix_seconds: at(93), used_bytes: 310e6 },
    { snapshot: "manual-a1", guid: "5", kind: "manual", created_unix_seconds: at(179), used_bytes: 1.1e9 },
    { snapshot: "before_deploy-140", guid: "6", kind: "before_deploy", created_unix_seconds: at(60 * 17), used_bytes: 540e6 },
  ];
}

export function verifyScenario() {
  try {
    return readFileSync(".verify/run/volumes-scenario", "utf8").trim();
  } catch {
    return "healthy";
  }
}
