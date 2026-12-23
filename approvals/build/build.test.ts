import { mkdtemp, readdir, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { build } from "vite";
import { expect, test, vi } from "vitest";
import { readSettings } from "./settings.ts";

const env = { APPROVALS_DOMAIN: "approve.example.net", APPROVALS_CLOUD: "https://cloud.example.com" };

async function built(): Promise<Map<string, string>> {
  const outDir = await mkdtemp(join(tmpdir(), "approvals-"));
  try {
    await build({ logLevel: "silent", build: { outDir, emptyOutDir: true } });
    const files = (await readdir(outDir, { recursive: true, withFileTypes: true })).filter((entry) => entry.isFile());
    return new Map(await Promise.all(files.map(async (file) => {
      const path = join(file.parentPath, file.name);
      return [path.slice(outDir.length + 1), await readFile(path, "latin1")] as const;
    })));
  } finally {
    await rm(outDir, { recursive: true });
  }
}

test("two builds are the same bytes, with no script or style in the page itself", async () => {
  for (const [name, value] of Object.entries(env)) vi.stubEnv(name, value);
  const [first, second] = [await built(), await built()];
  expect(second).toEqual(first);
  const page = first.get("index.html") ?? "";
  expect(page).not.toMatch(/<script(?![^>]*\ssrc=)|<style|\sstyle=|\son[a-z]+=/u);
  expect(page).not.toMatch(/(?:src|href)="(?!\.\/)/u);
  expect(first.get("_headers")).toMatch(/script-src 'self' 'wasm-unsafe-eval';.*connect-src 'self' https:\/\/cloud\.example\.com https:\/\/relay\.ployz\.dev wss:\/\/relay\.ployz\.dev;.*frame-ancestors 'none'/u);
});

test.each([
  ["no domain", { ...env, APPROVALS_DOMAIN: undefined }],
  ["Cloud on the page's own domain", { ...env, APPROVALS_CLOUD: "https://approve.example.net" }],
  ["Cloud under the page's domain, which could use its passkeys", { ...env, APPROVALS_CLOUD: "https://cloud.approve.example.net" }],
  ["Cloud over plain http", { ...env, APPROVALS_CLOUD: "http://cloud.example.com" }],
  ["a Cloud address with a path that would end the policy", { ...env, APPROVALS_CLOUD: "https://cloud.example.com; script-src *" }],
])("refuses to build with %s", (_, settings) => {
  expect(() => readSettings(settings)).toThrow();
});
