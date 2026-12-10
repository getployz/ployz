import { QueryClient } from "@tanstack/react-query";
import { afterEach, describe, expect, it } from "vitest";
import { getDbClient } from "#/collections/scope";
import { containerRow, containerRowOf } from "#/test/runtime-rows-seed";
import { decodeRuntimeEvent, getRuntimeRows, type RuntimeCollectionRow, type RuntimeRowsHandle } from "./runtime.collection";

const clients: QueryClient[] = [];
afterEach(async () => {
  for (const client of clients.splice(0)) { await getDbClient(client).cleanup(); client.clear(); }
});

function rowsFor(organizationSlug: string, sessionId = "session") {
  const queryClient = new QueryClient();
  clients.push(queryClient);
  return getRuntimeRows(organizationSlug, { queryClient, sessionId, userId: "user" });
}

const api = (id: string) => containerRowOf(containerRow(id, "m1", "production/api"));

function goLive(rows: RuntimeRowsHandle, ids: readonly string[], at = "2026-11-30T00:00:00Z") {
  rows.receive({ name: "runtime.status", data: { status: "live" } });
  rows.receive({ name: "runtime.snapshot", data: { rows: ids.map(api), at } });
  rows.receive({ name: "runtime.ready", data: {} });
}

const containers = (rows: RuntimeRowsHandle) =>
  rows.collection.toArray.flatMap((row: RuntimeCollectionRow) => row.kind === "container" ? [row.key] : []).sort();
const status = (rows: RuntimeRowsHandle) => {
  const row = rows.collection.get("status");
  return row?.kind === "status" ? row.status.status : undefined;
};

describe("getRuntimeRows", () => {
  // Catches a reconnect that empties the Cluster while the new snapshot streams in, which flashes "no servers".
  it("keeps the old rows through a reconnect's snapshot and swaps them all at its ready", () => {
    const rows = rowsFor("runtime-reconnect");
    goLive(rows, ["c1", "c2"]);

    rows.receive({ name: "runtime.status", data: { status: "reconnecting" } });
    rows.receive({ name: "runtime.snapshot", data: { rows: [api("c2"), api("c3")], at: "2026-11-30T00:01:00Z" } });
    expect(containers(rows)).toEqual(["c1", "c2"]);
    expect(status(rows)).toBe("reconnecting");

    rows.receive({ name: "runtime.status", data: { status: "live" } });
    rows.receive({ name: "runtime.ready", data: {} });
    expect(containers(rows)).toEqual(["c2", "c3"]);
    expect(status(rows)).toBe("live");
  });

  it("applies live row ops, and keeps a row Cloud couldn't read as it last was, marked incomplete", () => {
    const rows = rowsFor("runtime-ops");
    goLive(rows, ["c1", "c2"]);

    rows.receive({ name: "runtime.rows", data: { at: "2026-11-30T00:00:05Z", ops: [
      { op: "put", kind: "container", key: "c3", row: containerRow("c3", "m1", "production/api") },
      { op: "del", kind: "container", key: "c1" },
      { op: "incomplete", kind: "container", key: "c2" },
    ] } });

    expect(containers(rows)).toEqual(["c2", "c3"]);
    expect(rows.collection.get("container:c2")).toMatchObject({ incomplete: true, row: { id: "c2" } });
    expect(rows.collection.get("status")).toMatchObject({ at: "2026-11-30T00:00:05Z" });
  });

  it("keeps the rows as they were when the stream drops, and drops them when the Cluster can't be read", () => {
    const rows = rowsFor("runtime-lost");
    goLive(rows, ["c1"]);

    rows.lost();
    expect(containers(rows)).toEqual(["c1"]);
    expect(status(rows)).toBe("reconnecting");

    rows.receive({ name: "runtime.status", data: { status: "needs_upgrade" } });
    expect(containers(rows)).toEqual([]);
    expect(status(rows)).toBe("needs_upgrade");
  });

  it("drops a half-sent snapshot when the stream drops before its ready", () => {
    const rows = rowsFor("runtime-half");
    goLive(rows, ["c1"]);

    rows.receive({ name: "runtime.snapshot", data: { rows: [api("stale")], at: null } });
    rows.lost();
    goLive(rows, ["c2"]);
    expect(containers(rows)).toEqual(["c2"]);
  });

  it("isolates rows between query clients and sessions in the same Organization", () => {
    const first = rowsFor("organization", "first");
    const second = rowsFor("organization", "first");
    const nextSession = rowsFor("organization", "second");
    goLive(first, ["c1"]);
    expect(containers(first)).toEqual(["c1"]);
    expect(containers(second)).toEqual([]);
    expect(containers(nextSession)).toEqual([]);
  });

  it("seeds from an SSR snapshot only while connecting and never overwrites live SSE rows", () => {
    const rows = rowsFor("runtime-seed");
    rows.seed({ status: { status: "live" }, rows: [api("c1")], at: "2026-11-30T00:00:00Z" });
    expect(containers(rows)).toEqual(["c1"]);
    expect(status(rows)).toBe("live");
    expect(rows.collection.status).toBe("ready");

    // A stale snapshot seed after live data must be ignored.
    rows.receive({ name: "runtime.rows", data: { at: "2026-11-30T00:00:05Z", ops: [
      { op: "put", kind: "container", key: "c2", row: containerRow("c2", "m1", "production/api") },
    ] } });
    rows.seed({ status: { status: "live" }, rows: [api("stale")], at: "2026-11-30T00:00:00Z" });
    expect(containers(rows)).toEqual(["c1", "c2"]);
  });
});

describe("decodeRuntimeEvent", () => {
  it("reads nothing from an event that doesn't parse or doesn't fit its schema", () => {
    expect(decodeRuntimeEvent("runtime.rows", "{")).toBeNull();
    expect(decodeRuntimeEvent("runtime.rows", JSON.stringify({ services: [] }))).toBeNull();
    expect(decodeRuntimeEvent("runtime.status", JSON.stringify({ status: "needs_upgrade" }))).toEqual({ name: "runtime.status", data: { status: "needs_upgrade" } });
  });
});
