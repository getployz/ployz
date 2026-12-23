import { expect, test } from "vitest";
import { parseRequest } from "./request.ts";

const home = { v: 1, cluster: `${"A".repeat(43)}=`, servers: [{ id: "1", name: "web-1", identity: "a".repeat(64) }], members: [] };
const deploy = { ...home, kind: "deploy", patch: { namespace: "shop--production" } };
const DOMAIN = "approve.example.net";
const passkey = { credential_id: "id", public_key: { algorithm: "es256", key: "key" }, account: "bob@example.com", relying_party: { id: DOMAIN, origin: `https://${DOMAIN}/` } };
const person = { ...home, kind: "trust", key: { passkey } };
const read = (request: unknown) => parseRequest(request, DOMAIN);
const trust = { ...home, kind: "trust", key: { device: "key", label: "laptop" } };

test("reads a deploy and a trust request", () => {
  expect(read(deploy)).toMatchObject({ kind: "deploy", pins: {} });
  expect(read(trust)).toMatchObject({ kind: "trust", label: "laptop", key: { computer: "key" } });
  expect(read(person)).toMatchObject({ kind: "trust", key: { person: passkey } });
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
  expect(() => read(request)).toThrow("This page can't read the request");
});

test.each([
  ["Cloud's domain", { id: "cloud.example.com", origin: "https://cloud.example.com/" }],
  ["a parent of this page's", { id: "example.net", origin: `https://${DOMAIN}/` }],
  ["another origin", { id: DOMAIN, origin: "https://elsewhere.example/" }],
])("refuses a person's passkey made on %s", (_, relying_party) => {
  expect(() => read({ ...person, key: { passkey: { ...passkey, relying_party } } })).toThrow("That passkey wasn't made on this page");
});
