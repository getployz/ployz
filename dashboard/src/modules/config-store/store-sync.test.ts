import type { DeploymentSummary, EnvironmentRemoval, RowId, SyncRow } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { syncButtonLabel, syncPicks, syncPlaces } from "./store-sync";

// A row by its RowId, node and name in the node; no name brings the node whole.
const row = (id: string, node: string, name: string | null, extra: Partial<SyncRow> = {}): SyncRow => ({
  row: id as RowId, node, kind: "service", name, change: "edited", text: id, from: null, into: null, ticked: true, requires: null,
  secret: false, fingerprint: `f-${id}`, ...extra,
});

const image = row("a:source", "api", "source");
const appEnv = row("a:variables.APP_ENV", "api", "env.APP_ENV", { ticked: false });
const cache = row("c:node", "cache", null, { change: "new" });
const cacheMode = row("c:variables.MODE", "cache", "env.MODE", { change: "new", requires: cache.row });

describe("the Sync dialog over the Store", () => {
  it("brings in what the Store ticks but what the user unticked; a new node left out leaves its rows out", () => {
    const rows = [image, appEnv, cache, cacheMode];
    const picks = (...unticked: SyncRow[]) => syncPicks(rows, new Set(unticked.map((one) => one.row))).map((one) => one.row);
    expect(picks()).toEqual(["a:source", "c:node", "c:variables.MODE"]);
    expect(picks(cache)).toEqual(["a:source"]);
    // A new node's row can be left out on its own.
    expect(picks(cacheMode)).toEqual(["a:source", "c:node"]);
  });
});

describe("where a Sync comes from", () => {
  const listing = (name: string, copied_from: string | null = null) => ({ name, copied_from });

  it("starts from the Environment it was copied from, then every other one; a removed source is skipped", () => {
    const environments = [listing("production"), listing("staging"), listing("fix-api", "staging")];
    expect(syncPlaces(environments, "fix-api")).toEqual(["staging", "production"]);
    expect(syncPlaces(environments, "production")).toEqual(["staging", "fix-api"]);
    expect(syncPlaces([listing("production"), listing("fix-api", "gone")], "fix-api")).toEqual(["production"]);
  });
});

describe("the Sync button", () => {
  const removal = (status: DeploymentSummary["status"], in_flight: boolean) => asTestDouble<EnvironmentRemoval>()({ kind: "deployment", status, in_flight });
  const pending: EnvironmentRemoval = { kind: "pending", because: "pull_request", since: 0 };

  it("says a PR Environment's shutdown under way or failed, or Off, and Sync otherwise", () => {
    expect([pending, removal("running", true), removal("failed", false), removal("applied", false), null].map((one) => syncButtonLabel(true, one)))
      .toEqual(["Shutting down", "Shutting down", "Shutdown failed", "Off", "Sync"]);
    expect(syncButtonLabel(false, removal("running", true))).toBe("Sync");
  });
});
