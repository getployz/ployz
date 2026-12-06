import { readFileSync } from "node:fs";
import { FOURS, NORMAL, ONES, TWOS } from "#/modules/metrics/metrics.verify-fixture";
import type { ConfirmationTerms, FailoverChoice, FailoverTermsQuery, ListedSnapshot, MachineId, OperationId, Placed, Places } from "@ployz/sdk";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";

const GB = 1e9;

/** The FAKE_SERVERS lab's machine ids, by name. */
const id = (hex: string) => Schema.decodeUnknownSync(rustMachineIdSchema)(hex);
const MACHINES = { "fra-1": id(NORMAL), "fra-2": id(ONES), "syd-1": id(TWOS), "ams-1": id(FOURS) };

const mirror = (server: keyof typeof MACHINES, state: string, tone: Placed["tone"], size: number | null): Placed => ({
  mirror: `pg-data-${server}`, server, machine: MACHINES[server], slot: String(8_000_000_000 + Object.keys(MACHINES).indexOf(server)),
  newest_unix_seconds: Math.floor(Date.now() / 1000) - 360, state, tone, size_bytes: size,
});

const LIVE = mirror("syd-1", "Live · 6 min old", "good", 4.4 * GB);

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

/** The places the verify lab's Servers answer, in the CLI's words, for the scenario its cookie names. */
export function verifyPlaces(scenario: string): Places {
  switch (scenario) {
    case "copying":
      return { ...base, mirrors: [LIVE, mirror("ams-1", "Copying 1.8 GB of 4.4 GB", "change", 1.8 * GB)] };
    case "lagging":
      return { ...base, mirrors: [mirror("syd-1", "Lagging · 52 min old", "bad", 4.1 * GB), mirror("ams-1", "Lagging: no room on ams-1", "bad", 2.2 * GB)] };
    case "silent":
      return { ...base, mirrors: [LIVE, mirror("fra-2", "Not answering", "bad", null)], silent: [{ server: "fra-2", why: "is down or hasn't joined yet" }] };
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

/**
 * The Servers whose Mirror could take over: syd-1's while fra-1 is down, and fra-1's, the copy a move left there, while
 * syd-1, which the move handed it to, is down.
 */
export function verifyFailoverChoices(scenario: string, dockerVolume: string): FailoverChoice[] {
  const from = scenario === "home-down" ? "syd-1" : scenario === "handed-down" ? "fra-1" : null;
  if (from === null) return [];
  const skipped = scenario === "home-down" ? "fra-1" : "syd-1";
  const namespace = dockerVolume.split("_vol-")[0] ?? dockerVolume;
  return [{
    server: MACHINES[from], server_name: from, volume: dockerVolume, slot: mirror(from, "", "good", null).slot, point: "7",
    taken_at: (Math.floor(Date.now() / 60_000) - 6) * 60_000,
    birth: { namespace, ...FIXTURE_BIRTH },
    skipped: { machine: MACHINES[skipped], number: 7 },
  }];
}

const FIXTURE_BIRTH = { made_at: 1_700_000_000_000, nonce: "00000000000000000000000000000001" };

/** Terms as the Engine fills them, for a person to sign: a fresh operation and a ten-minute window from now. */
const window = () => {
  const now = Date.now();
  // SAFETY: an OperationId is 32 lowercase hex digits, which a UUID without its dashes is.
  return { operation: crypto.randomUUID().replaceAll("-", "") as OperationId, issued_at: now, expires_at: now + 10 * 60_000 };
};

/** The terms the Engine would give the fixture's failover: the chosen Mirror lands in the Volume the restore staged. */
export function verifyFailoverTerms({ choice, service, staged }: FailoverTermsQuery, cluster: string): ConfirmationTerms {
  return {
    cluster, namespace: staged.namespace, service, birth: choice.birth, skipped: choice.skipped, target: choice.server,
    volumes: [{ name: staged.into, origin: "ab".repeat(32), point: choice.point, taken_at: Math.floor(choice.taken_at / 1000) * 1000,
      mirror: { of: staged.source, slot: choice.slot } }],
    ...window(),
  };
}

/** The terms fra-1's own record would give for starting postgres again there, on the Volumes it gave syd-1. */
export function verifyStartAnywayTerms(server: MachineId, volumes: readonly string[], cluster: string): ConfirmationTerms {
  const namespace = volumes[0]?.split("_vol-")[0] ?? "";
  return {
    cluster, namespace, service: "postgres", birth: { namespace, ...FIXTURE_BIRTH }, skipped: { machine: MACHINES["syd-1"], number: 8 },
    target: server,
    volumes: volumes.map((name) => ({ name, origin: "cd".repeat(32), point: "6", taken_at: (Math.floor(Date.now() / 60_000) - 9) * 60_000 })),
    ...window(),
  };
}

export function verifySnapshots(now: number): ListedSnapshot[] {
  // Whole minutes, so a snapshot keeps its time across reads, as a real one does.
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

/** The scenario `.verify/run/volumes-scenario` names, healthy without one. */
export function verifyScenario() {
  try {
    return readFileSync(".verify/run/volumes-scenario", "utf8").trim();
  } catch {
    return "healthy";
  }
}
