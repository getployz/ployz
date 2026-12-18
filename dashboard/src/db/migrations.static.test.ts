import { execFile as execFileCallback } from "node:child_process";
import { existsSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { promisify } from "node:util";
import { expect, it } from "vitest";

const execFile = promisify(execFileCallback);

const drizzleKit = async (...args: string[]) => {
  const { DATABASE_URL: _, ...env } = process.env;
  const { stdout } = await execFile(process.execPath, ["node_modules/drizzle-kit/bin.js", ...args, "--output", "json"], {
    env,
    maxBuffer: 20 * 1024 * 1024,
  });
  return JSON.parse(stdout.trim().split("\n").at(-1) ?? "");
};

it("keeps every migration folder paired with migration.sql and a valid snapshot history", async () => {
  const missingSql = readdirSync("drizzle", { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && !existsSync(join("drizzle", entry.name, "migration.sql")))
    .map((entry) => entry.name);
  expect(missingSql).toEqual([]);
  expect(await drizzleKit("check")).toEqual({ status: "ok", dialect: "postgresql" });
});

it("matches schema.ts against the snapshot history", async () => {
  expect(await drizzleKit("generate", "--explain")).toEqual({ status: "no_changes", dialect: "postgresql" });
});
