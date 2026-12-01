"use strict";

const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const expectRpcError = require("./expect-rpc-error");
const { AbortController } = globalThis;

const addon = process.env.PLOYZ_SDK_ADDON;
const pkg = process.env.PLOYZ_SDK_PACKAGE;
const socketDirectory = process.env.PLOYZ_SOCKET_DIRECTORY;
const connectionsFor = (id) => [{ unix: path.join(socketDirectory, `${id}.sock`) }];
const machineId = process.env.PLOYZ_MACHINE_ID;

if (!addon || !pkg || !socketDirectory || !machineId) {
  throw new Error("Node runtime changes smoke is missing environment");
}

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ployz-sdk-changes-"));
fs.copyFileSync(path.join(pkg, "index.js"), path.join(dir, "index.js"));
fs.copyFileSync(path.join(pkg, "runtime-logs.js"), path.join(dir, "runtime-logs.js"));
fs.copyFileSync(path.join(pkg, "wrap.js"), path.join(dir, "wrap.js"));
fs.copyFileSync(addon, path.join(dir, "ployz-sdk.node"));
const sdk = require(dir);

function assertView(view, messages, label) {
  if (!view || typeof view !== "object") {
    throw new Error(`${label} must fold to a RuntimeView object`);
  }
  if (view.entry !== machineId) {
    throw new Error(`${label} must name its entry`);
  }
  if (!Array.isArray(view.volumes) || view.volumes.length === 0) {
    throw new Error(`${label} must carry replicated Docker Volumes`);
  }
  if (!view.incomplete.some((row) => row.kind === "container")) {
    throw new Error(`${label} must carry typed incomplete rows`);
  }
  if (!view.containers[0]?.resolved_spec) {
    throw new Error(`${label} must carry rich Container observations`);
  }
  if (view.specs || view.containers[0].spec_index != null) {
    throw new Error(`${label} leaked the normalized transport graph`);
  }
  if (!Array.isArray(view.services) || view.services.length !== 1) {
    throw new Error(`${label} must expose the derived Service view`);
  }
  const service = view.services[0];
  if (service.identity !== "app/api" || service.containers.length !== 1 ||
      service.containers[0].container_id !== view.containers[0].container_id) {
    throw new Error(`${label} Service view must come from these rows' Containers`);
  }
  const largest = Math.max(...messages.map((message) => Buffer.byteLength(JSON.stringify(message))));
  if (largest <= 4 * 1024 * 1024) {
    throw new Error(`${label} must carry a message above tonic's default decoding limit`);
  }
  const text = JSON.stringify(messages);
  for (const forbidden of [
    "BEGIN CERTIFICATE",
    "BEGIN PRIVATE KEY",
    "private_key",
    "challenge_token",
    "challenge_response",
    "renewal_token",
  ]) {
    if (text.includes(forbidden)) {
      throw new Error(`${label} leaked ${forbidden}`);
    }
  }
}

/** One stream's snapshot, folded until ready, then the stream aborted. */
async function takeSnapshot(client) {
  const ac = new AbortController();
  const rows = new sdk.RuntimeRows();
  const messages = [];
  for await (const change of client.runtime.changes({ signal: ac.signal })) {
    messages.push(change);
    rows.apply(change);
    if (rows.ready()) ac.abort();
  }
  if (!rows.ready()) {
    throw new Error(`the stream ended before its snapshot was ready, after ${messages.length} messages`);
  }
  return { view: rows.view(), messages };
}

(async () => {
  const client = await sdk.connect({ connections: connectionsFor(machineId) });
  const first = await takeSnapshot(client);
  assertView(first.view, first.messages, "first stream");
  const about = await client.about();
  if (!about.capabilities.includes("ployz.rpc.describe-contract.v1")) {
    throw new Error("about() must still work after AbortSignal ends the stream");
  }
  const second = await takeSnapshot(client);
  assertView(second.view, second.messages, "reconnected stream");

  const closing = client.runtime.changes()[Symbol.asyncIterator]();
  if ((await closing.next()).value?.t !== "snapshot") {
    throw new Error("a stream opens with its snapshot");
  }
  for (;;) {
    const { value } = await closing.next();
    if (value?.t === "ready") break;
  }
  const pending = closing.next();
  await client.close();
  if (!(await pending).done) {
    throw new Error("Session close must end an open stream");
  }
  try {
    await takeSnapshot(client);
    throw new Error("runtime changes after close must fail");
  } catch (error) {
    const rpc = expectRpcError(sdk, error);
    if (rpc.code !== "unavailable") {
      throw new Error(`expected unavailable after close, got ${rpc.code}: ${rpc.message}`);
    }
  }
  console.log("ok");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
