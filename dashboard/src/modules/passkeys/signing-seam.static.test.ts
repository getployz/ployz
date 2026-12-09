import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { expect, it } from "vitest";

const SRC = join(process.cwd(), "src");

const sources = readdirSync(SRC, { recursive: true, withFileTypes: true })
  .filter((entry) => entry.isFile() && /\.tsx?$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name))
  .map((entry) => relative(SRC, join(entry.parentPath, entry.name)))
  .map((file) => ({ file, text: readFileSync(join(SRC, file), "utf8") }));

const matching = (pattern: RegExp) => sources.filter(({ text }) => pattern.test(text)).map(({ file }) => file).sort();

it("signs what a person approves only through the session's `approve`, the passkey's own copy of the Sealing Key aside", () => {
  expect(matching(/\bpasskeyAnswer\(/)).toEqual([
    "modules/passkeys/browser-session.ts",
    "modules/passkeys/passkey-statement.ts",
    "modules/sealing/use-passkey-copy.ts",
  ]);
  expect(matching(/navigator\.credentials\.get\(/)).toEqual(["modules/passkeys/passkey-statement.ts"]);
});
