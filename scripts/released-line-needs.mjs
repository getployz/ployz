#!/usr/bin/env node
// Merging to main deploys ployz.sh for every release line. Fails when ployz.sh, as this checkout would deploy
// it, stops serving something a released version of a supported line downloads. Reads release tags, not the network.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

// When a line's support ends, remove it here. With none left, delete this script and its step in ci.yml.
const SUPPORTED_LINES = ["0.4"];

const ROOT = join(import.meta.dirname, "..");
const SITE = join(ROOT, "core/site");
const git = (...args) => execFileSync("git", args, { cwd: ROOT, encoding: "utf8", maxBuffer: 1 << 26 });

const INSTALLER = readFileSync(join(ROOT, "core/install.sh"), "utf8");

const needs = [];
const need = (path, what, tag) => needs.push({ path, what, tag });
const dropped = new Map();
const drop = (what, tag) => dropped.set(what, [...(dropped.get(what) ?? []), tag]);

const channels = mkdtempSync(join(tmpdir(), "released-line-channels-"));
const staged = mkdtempSync(join(tmpdir(), "released-line-site-"));
process.on("exit", () => [channels, staged].forEach((dir) => rmSync(dir, { recursive: true, force: true })));

for (const line of SUPPORTED_LINES) {
  const tags = git("tag", "--list", `v${line}.*`, "--sort=version:refname").split("\n").filter(Boolean);
  if (tags.length === 0) throw new Error(`no v${line}.* tags in this clone; run: git fetch origin --tags`);
  mkdirSync(join(channels, `v${line}`));
  for (const tag of tags) {
    need("/", "the install script", tag);
    for (const channel of ["stable", "beta"]) {
      for (const pointer of [channel, `v${line}/${channel}`]) {
        writeFileSync(join(channels, pointer), `${tag}\n`);
        need(`/${pointer}`, "a release channel", tag);
      }
    }
    // The same pins core/scripts/check-pinned-images.sh pulls when a release is cut.
    const pins = git("grep", "-hoE", '"ghcr\\.io/[^"]+@sha256:[0-9a-f]{64}"', tag, "--", "core/crates/ployzd*/src/*");
    for (const [, repository, digest] of pins.matchAll(/"ghcr\.io\/([^":@]+)[^"@]*@(sha256:[0-9a-f]{64})"/g)) {
      need(`/v2/${repository}/manifests/${digest}`, `the image ${repository}`, tag);
      need(`/v2/${repository}/blobs/${digest}`, `the image ${repository}`, tag);
    }
    const archives = git("show", `${tag}:core/crates/ployz-core/release-archives.txt`).match(/\S+\.tar\.gz/g);
    for (const archive of archives.filter((name) => name.startsWith("ployz_"))) {
      if (!INSTALLER.includes(archive)) drop(`${archive} in core/install.sh`, tag);
    }
    const key = git("show", `${tag}:core/crates/ployz-core/release.pub`).split("\n")[1];
    if (!INSTALLER.includes(key)) drop(`the release key ${key} in core/install.sh`, tag);
    for (const asset of ["checksums.txt", "checksums.txt.minisig", ...archives]) {
      need(`/releases/download/${tag}/${asset}`, `the release download ${asset}`, tag);
    }
  }
}

execFileSync("bash", [join(ROOT, "core/scripts/stage-ployz-sh-site.sh")], {
  env: { ...process.env, PLOYZ_SH_SITE_DIR: staged, PLOYZ_SH_CHANNELS_DIR: channels },
});
globalThis.caches = { default: { match: async () => undefined, put: async () => {} } };
globalThis.fetch = async () => Response.json({ token: "upstream" });

async function serves(path) {
  if (existsSync(join(staged, path === "/" ? "index.html" : path))) return true;
  const parts = path.split("/").slice(1);
  for (let depth = parts.length - 1; depth > 0; depth--) {
    const file = join(SITE, "functions", ...parts.slice(0, depth), "[[path]].js");
    if (!existsSync(file)) continue;
    const { onRequest } = await import(`data:text/javascript,${encodeURIComponent(readFileSync(file, "utf8"))}`);
    const request = new Request(`https://ployz.sh${path}`);
    return (await onRequest({ request, params: { path: parts.slice(depth) }, waitUntil: () => {} })).ok;
  }
  return false;
}

for (const { path, what, tag } of needs) {
  if (!(await serves(path))) drop(`${what} at ${path.replace(tag, "<tag>")}`, tag);
}
for (const [what, tags] of dropped) {
  console.error(`ployz.sh would drop ${what}, which released ${tags[0]} to ${tags.at(-1)} need`);
}
if (dropped.size > 0) {
  console.error(
    "Put it back, even if main no longer uses it. ployz.sh is core/install.sh and core/site; its images are " +
      "REPOSITORIES in core/site/functions/v2/[[path]].js. Once a line is out of support, remove it from " +
      "SUPPORTED_LINES in scripts/released-line-needs.mjs.",
  );
  process.exit(1);
}
console.log(`ployz.sh still serves what released ${SUPPORTED_LINES.join(", ")} versions need`);
