import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { expect, it } from "vitest";

/**
 * A textual tripwire, not a boundary: it greps Cloud's sources for the strings a new path to the App's authority would
 * likely use, so such a path shows up in review. Code that builds those strings another way passes it. In minter mode
 * the boundary is the minter's own policy, which Cloud's code can't widen.
 */
const SRC = join(process.cwd(), "src");
const AUTHORITY = "modules/github/github-authority.server.ts";

const sources = readdirSync(SRC, { recursive: true, withFileTypes: true })
  .filter((entry) => entry.isFile() && /\.tsx?$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name))
  .map((entry) => relative(SRC, join(entry.parentPath, entry.name)))
  .map((file) => ({ file, text: readFileSync(join(SRC, file), "utf8") }));

const matching = (pattern: RegExp) => sources.filter(({ text }) => pattern.test(text)).map(({ file }) => file).sort();

it("reads the App's key and client secret only where the App's authority is held", () => {
  expect(matching(/\bapp(PrivateKey|ClientSecret)\b/)).toEqual([AUTHORITY, "server/config.server.ts"]);
});

it("mints tokens and exchanges sign-in codes only through the App's authority", () => {
  expect(matching(/\/access_tokens\b|\/login\/oauth\/access_token\b/)).toEqual([AUTHORITY]);
});

it("names no GitHub Actions path: Cloud dispatches, reads and cancels no run", () => {
  expect(matching(/\/actions\//)).toEqual([]);
});

it("writes to GitHub only through the App's authority", () => {
  const writing = sources
    .filter(({ text }) => /origins\.api\b|api\.github\.com/.test(text) && /method\s*:\s*["'`](POST|PUT|PATCH|DELETE)\b/i.test(text))
    .map(({ file }) => file);
  expect(writing).toEqual([AUTHORITY]);
});
