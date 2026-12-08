import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import type { TemplateSpec } from "../src/helpers.ts";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const catalogDir = join(root, "catalog");
const compiledDir = join(root, "compiled");
const checkOnly = process.argv.includes("--check");

function sortKeys(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(sortKeys);
  }
  if (value !== null && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      const entry = (value as Record<string, unknown>)[key];
      if (entry !== undefined) {
        out[key] = sortKeys(entry);
      }
    }
    return out;
  }
  return value;
}

const files = (await readdir(catalogDir))
  .filter((name) => name.endsWith(".ts"))
  .sort();

await mkdir(compiledDir, { recursive: true });

const expectedFiles = new Set<string>();
const drift: string[] = [];

for (const file of files) {
  const mod = (await import(pathToFileURL(join(catalogDir, file)).href)) as {
    default?: TemplateSpec;
  };
  const spec = mod.default;
  if (!spec || spec.schema !== 1 || !spec.id) {
    throw new Error(`${file}: default export must be a schema 1 TemplateSpec with an id`);
  }
  const outName = `${spec.id}.json`;
  expectedFiles.add(outName);
  const outPath = join(compiledDir, outName);
  const rendered = `${JSON.stringify(sortKeys(spec), null, 2)}\n`;

  if (checkOnly) {
    let existing = "";
    try {
      existing = await readFile(outPath, "utf8");
    } catch {
      drift.push(`missing compiled/${outName}`);
      continue;
    }
    if (existing !== rendered) {
      drift.push(`stale compiled/${outName}`);
    }
  } else {
    await writeFile(outPath, rendered, "utf8");
  }
}

if (checkOnly) {
  const existingFiles = (await readdir(compiledDir)).filter((name) => name.endsWith(".json"));
  for (const name of existingFiles) {
    if (!expectedFiles.has(name)) {
      drift.push(`extra compiled/${name}`);
    }
  }
  if (drift.length > 0) {
    console.error(`templates/compiled is out of date:\n  - ${drift.join("\n  - ")}\nRun: node templates/scripts/build.ts`);
    process.exit(1);
  }
  console.log(`Verified ${files.length} compiled templates.`);
} else {
  console.log(`Built ${files.length} templates into templates/compiled/.`);
}
