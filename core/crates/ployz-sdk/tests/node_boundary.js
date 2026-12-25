"use strict";
// What the addon says to JavaScript about a malformed Connection list or expected Cluster:
// the error text, which argument fails first, and whether it throws or rejects.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");

const pkg = path.join(__dirname, "..");
const binding = require(path.join(pkg, "ployz-sdk.node"));
const { RpcError, rpc } = require(path.join(pkg, "wrap.js"));
const { Client, RuntimeRows } = require(pkg);

const key = `${"A".repeat(43)}=`;
const tcp = [{ tcp: "127.0.0.1:1" }];
const invalid = message => error =>
  error instanceof RpcError && error.code === "invalid_argument" && error.message === message;

// The default addon refuses a Unix connection as malformed; the `eval` build accepts it on purpose.
const unixAccepted = (() => {
  try {
    rpc(binding.startConnections)([{ unix: "/run/ployz.sock" }]).cancel();
    return true;
  } catch {
    return false;
  }
})();

const MALFORMED = "invalid management connections";
const EMPTY = "connections must not be empty";
const EXPECT = "expect must name a base64 Sealing public key";

test("startConnections throws the refusal for the first argument that fails", () => {
  const start = rpc(binding.startConnections);
  assert.throws(() => start([]), invalid(EMPTY));
  assert.throws(() => start("not a list"), invalid(MALFORMED));
  assert.throws(() => start([{ tcp: 7 }]), invalid(MALFORMED));
  if (!unixAccepted) assert.throws(() => start([{ unix: "/run/ployz.sock" }]), invalid(MALFORMED));
  assert.throws(() => start(tcp, null, null, { sealingPublicKey: "not-a-key" }), invalid(EXPECT));
  assert.throws(() => start(tcp, null, null, "key"), invalid(EXPECT));
  assert.throws(() => start("not a list", null, null, { sealingPublicKey: "not-a-key" }), invalid(MALFORMED));
  assert.throws(() => start([], null, null, { sealingPublicKey: "not-a-key" }), invalid(EXPECT));
});

test("startConnections takes an absent or null expectation as none", () => {
  const start = rpc(binding.startConnections);
  for (const expect of [undefined, null]) {
    const pending = start(tcp, null, null, expect);
    pending.cancel();
  }
  const pending = start(tcp, null, null, { sealingPublicKey: key, allowUnverified: true });
  pending.cancel();
});

test("RuntimeRows refuses a broken stream order and keeps its fold for the reconnect", () => {
  const rows = new RuntimeRows();
  const apply = change => rows.apply(change);
  const entry = "a".repeat(32);
  const incomplete = { op: "incomplete", kind: "volume", key: `${entry}/pgdata` };
  assert.throws(() => apply({ t: "ready" }), error => error.code === "unavailable");
  assert.throws(() => apply("nonsense"), invalid("not a runtime change"));
  assert.deepEqual(apply({ t: "from_a_newer_daemon" }), []);
  assert.deepEqual(apply({ t: "snapshot", entry }), []);
  assert.deepEqual(apply({ t: "rows", ops: [incomplete], at: "2026-11-30T07:01:00Z" }), []);
  assert.equal(rows.ready(), false);
  assert.deepEqual(apply({ t: "ready" }), [incomplete]);
  assert.equal(rows.ready(), true);
  assert.throws(() => apply({ t: "ready" }), error => error.code === "unavailable");
  const view = rows.view();
  assert.equal(view.entry, entry);
  assert.deepEqual(view.incomplete, [{ kind: "volume", key: `${entry}/pgdata` }]);
  assert.deepEqual(view.machines, []);
});

test("the log tail finds its Containers in the entry's runtime rows", async () => {
  const container = require("./runtime-container.json");
  const changes = [
    { t: "snapshot", entry: container.machine_id },
    { t: "rows", ops: [{ op: "put", kind: "container", row: container }], at: "2026-11-30T14:29:16Z" },
    { t: "ready" },
  ];
  const opened = [];
  const client = new Client({
    runtimeChanges: async () => ({ next: async () => changes.shift() ?? null, cancel() {} }),
    containerLogs: async (input) => {
      opened.push(input.container_id);
      return { next: async () => null, cancel() {} };
    },
  });
  for await (const event of client.runtime.logs({ sealed: {}, follow: false })) assert.fail(`unexpected ${event.type}`);
  assert.deepEqual(opened, [container.container_id]);
});

// Cloud shows a Server's join time and build slots, and records Servers that left or went silent, from `machines()`
// alone: a value it drops or an incomplete Server it hides is a wrong Servers page or a false offline alert.
test("RuntimeRows.machines() answers what view() does of the Machines", () => {
  const container = require("./runtime-container.json");
  const [joined, unread] = ["b".repeat(32), "c".repeat(32)];
  const machine = (id, extra) => ({
    op: "put",
    kind: "machine",
    row: {
      machine: {
        id, name: `web-${id[0]}`, subnet: "10.210.0.0/24", public_ip: null, public_key: Array(32).fill(1), waypost_key: Array(32).fill(2), labels: {},
        accepts_builds: true, accepts_services: false, accepts_ingress: true, advertised_endpoints: ["203.0.113.10:51820"],
        build_concurrency: null,
        runtime: {
          daemon_version: "0.5.0", docker_version: "27.0.0", hostname: "web", architecture: "x86_64",
          os_pretty_name: "Ubuntu", kernel_version: "6.8", memory_total_bytes: 64 * 2 ** 30, capabilities: [],
        },
      },
      membership: "up",
      heard: "answered",
      ...extra,
    },
  });
  const rows = new RuntimeRows();
  rows.apply({ t: "snapshot", entry: container.machine_id });
  rows.apply({
    t: "rows",
    at: "2026-11-30T14:29:16Z",
    ops: [
      machine(container.machine_id),
      machine(joined, { joined_at: 1796048785637 }),
      { op: "incomplete", kind: "machine", key: unread },
      { op: "put", kind: "container", row: container },
      { op: "incomplete", kind: "container", key: container.container_id },
    ],
  });
  rows.apply({ t: "ready" });
  const { machines, effective_build_concurrency, joined_at, incomplete } = rows.view();
  assert.equal(machines.length, 2);
  assert.equal(incomplete.length, 2);
  assert.equal(joined_at[joined], 1796048785637);
  assert.ok(effective_build_concurrency[joined] > 1);
  assert.deepEqual(rows.machines(), {
    machines, effective_build_concurrency, joined_at,
    incomplete: [{ kind: "machine", key: unread }],
  });
});
