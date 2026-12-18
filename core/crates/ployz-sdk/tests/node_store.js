"use strict";

// Store seams Cloud's workers call refuse malformed input before any read.
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const expectRpcError = require("./expect-rpc-error");

const addon = process.env.PLOYZ_SDK_ADDON;
const pkg = process.env.PLOYZ_SDK_PACKAGE;
if (!addon || !pkg) {
  throw new Error("Node Store smoke is missing environment");
}

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ployz-sdk-store-"));
fs.copyFileSync(path.join(pkg, "index.js"), path.join(dir, "index.js"));
fs.copyFileSync(path.join(pkg, "runtime-logs.js"), path.join(dir, "runtime-logs.js"));
fs.copyFileSync(path.join(pkg, "wrap.js"), path.join(dir, "wrap.js"));
require("./place-addon.js")(addon, dir);
const sdk = require(dir);

async function expectInvalid(what, fn) {
  try {
    await fn();
  } catch (error) {
    const rpc = expectRpcError(sdk, error);
    if (rpc.code !== "invalid_argument") {
      throw new Error(`${what}: expected invalid_argument, got ${rpc.code}: ${rpc.message}`);
    }
    return;
  }
  throw new Error(`${what}: expected a refusal`);
}

(async () => {
  const open = () => sdk.openConfigStore(`sqlite:${path.join(dir, "store.db")}`, "a sealing secret long enough for tests");
  const store = await open();
  // The open that converts Conditional Syncs to offers hands back its receipt, once.
  const converted = store.converted();
  if (converted === null || Object.values(converted).some((count) => count !== 0)) {
    throw new Error(`a fresh Store converts nothing: ${JSON.stringify(converted)}`);
  }
  if ((await open()).converted() !== null) {
    throw new Error("a reopened Store has no receipt");
  }
  for (const call of ["branchHead", "awaitingMerge"]) {
    await expectInvalid(`${call} organization`, () => store[call]("Not An Id!", 1, "main"));
    await expectInvalid(`${call} repository`, () => store[call]("acme", -1, "main"));
    await expectInvalid(`${call} branch`, () => store[call]("acme", 1, "no spaces allowed"));
  }
  // Sources are checkouts and an upload, or why Cloud couldn't read them: not both.
  await expectInvalid("runDeployment sources", () =>
    store.runDeployment("acme", "00000000-0000-4000-8000-000000000001", "runner-1", [], {
      checkouts: { web: dir },
      failure: "clone failed",
    }),
  );
  // Well-formed input reads: nothing seen yet.
  if ((await store.branchHead("acme", 1, "main")) !== null) {
    throw new Error("an unseen branch has no head");
  }

  // A tool's reads cross JavaScript and back the way Cloud answers them; a Volume's
  // 5 GB bound is past u32, so napi hands it back as a float.
  await store.write("acme", {
    command: "create_project",
    id: "00000000-0000-4000-8000-000000000001",
    name: "shop",
    default_environment: "00000000-0000-4000-8000-000000000002",
  });
  await store.write("acme", { command: "create_volume", id: "00000000-0000-4000-8000-000000000005", name: "pgdata" });
  let turn = sdk.agentStart("environment_show", {}, { project: "shop", environment: null, store: { at: "cloud", organization: "acme" } }, "call-1", []);
  while (turn.step.step !== "done") {
    const answers = [];
    for (const { at, ask } of turn.step.asks) {
      answers.push(at === "cloud"
        ? { error: { code: "unavailable", message: "No Server answered." } }
        : { value: await store.read("acme", ask) });
    }
    turn = sdk.agentResume(turn.state, answers);
  }
  if (!turn.step.result.ok || turn.step.result.value.volumes[0] !== "pgdata") {
    throw new Error(`environment_show reads a Volume back: ${JSON.stringify(turn.step.result)}`);
  }
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
