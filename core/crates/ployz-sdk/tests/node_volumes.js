"use strict";

const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const fleetConnections = require("./fleet-connections");
const expectRpcError = require("./expect-rpc-error");

const addon = process.env.PLOYZ_SDK_ADDON;
const pkg = process.env.PLOYZ_SDK_PACKAGE;
const socketDirectory = process.env.PLOYZ_SOCKET_DIRECTORY;
const connectionsFor = (id) => [{ unix: path.join(socketDirectory, `${id}.sock`) }];
const machineId = process.env.PLOYZ_MACHINE_ID;
const machineA = process.env.PLOYZ_MACHINE_A;
const machineB = process.env.PLOYZ_MACHINE_B;
const machineC = process.env.PLOYZ_MACHINE_C;

if (
  !addon ||
  !pkg ||
  !socketDirectory ||
  !machineId ||
  !machineA ||
  !machineB ||
  !machineC
) {
  throw new Error("Node volume smoke is missing environment");
}

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ployz-sdk-volumes-"));
fs.copyFileSync(path.join(pkg, "index.js"), path.join(dir, "index.js"));
fs.copyFileSync(path.join(pkg, "runtime-logs.js"), path.join(dir, "runtime-logs.js"));
fs.copyFileSync(path.join(pkg, "wrap.js"), path.join(dir, "wrap.js"));
require("./place-addon.js")(addon, dir);
const sdk = require(dir);

async function expectRpc(fn, code) {
  try {
    await fn();
    throw new Error(`expected ${code}`);
  } catch (error) {
    const rpc = expectRpcError(sdk, error);
    if (rpc.code !== code) {
      throw new Error(`expected ${code}, got ${rpc.code}: ${rpc.message}`);
    }
    return rpc;
  }
}

function volume(machine, name) {
  return { machine_id: machine, name };
}

(async () => {
  // Malformed input is refused before any Server is dialed.
  await expectRpc(() => sdk.observeVolumes("not connections", ["data"]), "invalid_argument");
  await expectRpc(() => sdk.observeVolumes(connectionsFor(machineId), [""]), "invalid_argument");

  if (typeof sdk.Client.prototype.removeVolumes !== "function") {
    throw new Error("Client.removeVolumes must be a method");
  }

  const client = await sdk.connect({ connections: fleetConnections(socketDirectory, machineId) });

  const destroyed = await client.removeVolumes({
    volumes: [volume(machineA, "data")],
    force: false,
  });
  const assert = require("node:assert/strict");
  assert.deepEqual(destroyed, [{ id: volume(machineA, "data"), outcome: { status: "removed" } }]);

  const partial = await client.removeVolumes({
    volumes: [volume(machineA, "data"), volume(machineB, "data"), volume(machineB, "logs")],
  });
  assert.equal(partial.length, 3);
  assert.deepEqual(partial[0], destroyed[0]);
  for (const name of ["data", "logs"]) {
    const failure = partial.find((entry) => entry.id.machine_id === machineB && entry.id.name === name);
    assert.equal(failure.outcome.status, "failed");
    assert.equal(failure.outcome.error.code, "unavailable");
  }

  await expectRpc(
    () => client.removeVolumes({ volumes: ["data"] }),
    "invalid_argument",
  );
  await expectRpc(
    () => client.removeVolumes({ volumes: [{ name: "data" }] }),
    "invalid_argument",
  );

  // A well-formed switch verb reaches the Machine instead of failing to parse; this
  // fixture's Machine B refuses every switch verb, Machine A never answers one, and the
  // entry Machine cannot dial Machine C.
  const forget = { command: "set_volume_copy", payload: { name: "data", expect: { kind: "none" }, want: { kind: "forget" } } };
  const refused = await expectRpc(() => client.volumeSwitch(machineB, forget), "unsupported");
  if (refused.unanswered !== false) throw new Error("a Machine's refusal is an answer");
  const silent = await expectRpc(() => client.volumeSwitch(machineA, forget), "unavailable");
  if (silent.unanswered !== true) throw new Error("a switch no Machine answered must say so, since it may have been taken");
  if (refused.targetUnreached !== false) throw new Error("a Machine's refusal reached its target");
  if (silent.targetUnreached !== false) throw new Error("a lost reply may have reached its target");
  const undialed = await expectRpc(() => client.volumeSwitch(machineC, forget), "unavailable");
  if (undialed.targetUnreached !== true) throw new Error("a switch the entry could not dial must say it never reached the target");
  if (undialed.unanswered !== false) throw new Error("a switch that never reached its target cannot have been taken");

  await client.close();
  await expectRpc(
    () => client.removeVolumes({ volumes: [volume(machineA, "data")] }),
    "unavailable",
  );
  console.log("ok");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
