import type { DeploymentSummary, EnvironmentRemoval, RowId, SyncRow } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { closesIn, syncButtonState, syncPicks } from "./store-sync";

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

describe("the Sync button", () => {
  const branch = { parent: "production", pull_request: null };
  const pr = { ...branch, pull_request: { repository_id: 1, number: 142 } };
  const removal = (status: DeploymentSummary["status"], in_flight: boolean) => asTestDouble<EnvironmentRemoval>()({ kind: "deployment", status, in_flight });
  const pending: EnvironmentRemoval = { kind: "pending", because: "synced", since: 0 };

  it("says the first that applies: a shutdown under way or failed, Off, then what a Sync from the Parent brings in", () => {
    expect([
      syncButtonState(pr, pending, 4),
      syncButtonState(pr, removal("running", true), 4),
      syncButtonState(pr, removal("failed", false), 4),
      syncButtonState(pr, removal("applied", false), 4),
      syncButtonState(branch, pending, 4),
      syncButtonState(branch, removal("running", true), 4),
      syncButtonState(branch, null, 4),
      syncButtonState(branch, null, 0),
      syncButtonState(branch, null, null),
    ].map(({ label, count }) => ({ label, count }))).toEqual([
      { label: "Shutting down", count: null },
      { label: "Shutting down", count: null },
      { label: "Shutdown failed", count: null },
      { label: "Off", count: null },
      { label: "Closing", count: null },
      { label: "Closing", count: null },
      { label: "Sync", count: 4 },
      { label: "In sync", count: null },
      { label: "Sync", count: null },
    ]);
    // Where its Sync comes from, whatever it says.
    expect(syncButtonState(pr, removal("applied", false), 4)).toMatchObject({ from: "production" });
  });

  it("says in whole days when an idle Branch closes", () => {
    const day = 24 * 60 * 60;
    expect([closesIn(5 * day, 0), closesIn(4.2 * day, 0), closesIn(60, 0), closesIn(0, 60)])
      .toEqual(["Closes in 5 days", "Closes in 5 days", "Closes in 1 day", "Closes in 1 day"]);
  });
});
