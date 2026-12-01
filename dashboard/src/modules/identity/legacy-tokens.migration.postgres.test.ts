import { randomUUID } from "node:crypto";
import { execFile as execFileCallback } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { Client } from "pg";
import { describe, expect, inject, test } from "vitest";

const execFile = promisify(execFileCallback);
const migration = "20261201070229_legacy_tokens";
const migrations = resolve("drizzle");

async function migrate(databaseUrl: string, folder: string) {
  const cache = resolve("node_modules/.cache");
  mkdirSync(cache, { recursive: true });
  const config = join(mkdtempSync(join(cache, "ployz-migration-config-")), "drizzle.config.ts");
  writeFileSync(config, [
    'import { defineConfig } from "drizzle-kit";',
    `export default defineConfig({ dialect: "postgresql", schema: "${resolve("src/db/schema.ts")}", out: "${folder}", dbCredentials: { url: "${databaseUrl}" } });`,
  ].join("\n"));
  await execFile(process.execPath, ["node_modules/drizzle-kit/bin.cjs", "migrate", "--config", config], { maxBuffer: 20 * 1024 * 1024 });
}

function migrationsBefore(name: string) {
  const folder = mkdtempSync(join(tmpdir(), "ployz-migrations-before-"));
  for (const entry of readdirSync(migrations)) {
    if (entry < name) symlinkSync(join(migrations, entry), join(folder, entry));
  }
  return folder;
}

async function withClient<A>(url: string, use: (client: Client) => Promise<A>) {
  const client = new Client({ connectionString: url });
  await client.connect();
  try {
    return await use(client);
  } finally {
    await client.end();
  }
}

describe("legacy token migration", () => {
  test("an unclaimed Agent sandbox's token stops signing in but keeps the claim window it promised", async () => {
    const name = `migration_${randomUUID().replaceAll("-", "")}`;
    const admin = inject("postgresAdminUrl");
    await withClient(admin, (client) => client.query(`create database ${name}`));
    const url = new URL(admin);
    url.pathname = `/${name}`;
    try {
      await migrate(url.href, migrationsBefore(migration));
      const expiresAt = new Date(Date.now() + 20 * 60 * 60 * 1000);
      const [sandbox, ci] = await withClient(url.href, async (client) => {
        const organization = (await client.query(`insert into organization (name, slug) values ('Agent sandbox', 'anon-1') returning id`)).rows[0].id;
        const agent = (await client.query(`insert into "user" (email, name, is_anonymous) values ('a@anonymous.ployz.invalid', 'Agent', true) returning id`)).rows[0].id;
        await client.query(`insert into member (user_id, organization_id, role) values ($1, $2, 'owner')`, [agent, organization]);
        const token = (kind: string, tokenName: string, hash: string) => client.query(
          `insert into organization_token (organization_id, user_id, name, kind, secret_hash, expires_at) values ($1, $2, $3, $4, $5, $6) returning id`,
          [organization, agent, tokenName, kind, hash, expiresAt],
        ).then((result) => result.rows[0].id as string);
        return [await token("agent", "Agent sandbox", "a".repeat(64)), await token("cli", "ci", "b".repeat(64))];
      });
      await migrate(url.href, migrations);
      await withClient(url.href, async (client) => {
        const rows = (await client.query(`select id, secret_hash, expires_at from organization_token`)).rows;
        expect(rows).toEqual([{ id: sandbox, secret_hash: `revoked:${sandbox}`, expires_at: expiresAt }]);
        expect(rows.some((row) => row.id === ci)).toBe(false);
      });
    } finally {
      await withClient(admin, (client) => client.query(`drop database if exists ${name} with (force)`));
    }
  }, 120_000);
});
