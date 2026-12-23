import { expect, test } from "vitest";
import { parseRequest } from "./request.ts";

const home = { v: 1, cluster: `${"A".repeat(43)}=`, servers: [{ id: "1", name: "web-1", identity: "a".repeat(64) }], members: [] };
const deploy = { ...home, kind: "deploy", patch: { namespace: "shop--production" } };
const trust = { ...home, kind: "trust", key: { device: "key", label: "laptop" } };

test("reads a deploy and a trust request", () => {
  expect(parseRequest(deploy)).toMatchObject({ kind: "deploy", pins: {} });
  expect(parseRequest(trust)).toMatchObject({ kind: "trust", label: "laptop", key: { computer: "key" } });
});

test.each([
  ["a deploy that also trusts a key", { ...deploy, key: trust.key }],
  ["a trust request that also deploys", { ...trust, patch: deploy.patch }],
  ["a field this page doesn't know", { ...deploy, steps: [] }],
  ["an unknown field inside the key", { ...trust, key: { ...trust.key, scope: "all" } }],
  ["two keys at once", { ...trust, key: { device: "key", passkey: {} } }],
  ["another kind", { ...home, kind: "rule" }],
  ["another version", { ...deploy, v: 2 }],
  ["a Cluster that isn't a key", { ...deploy, cluster: "home" }],
  ["a Server's key that isn't 32 bytes", { ...deploy, members: [{ id: "1", public_key: "tVdAOzDy" }] }],
  ["a Server with no address", { ...deploy, servers: [{ id: "1", name: "web-1", identity: "elsewhere.example" }] }],
])("refuses %s", (_, request) => {
  expect(() => parseRequest(request)).toThrow("This page can't read the request");
});
