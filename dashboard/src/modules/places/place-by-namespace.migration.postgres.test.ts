import { randomUUID } from "node:crypto";
import { execFile as execFileCallback } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { Client } from "pg";
import { expect, inject, test } from "vitest";

const execFile = promisify(execFileCallback);
const migration = "20261219003019_place_by_namespace";
const migrations = resolve("drizzle");

async function migrate(databaseUrl: string, folder: string) {
  const cache = resolve("node_modules/.cache");
  mkdirSync(cache, { recursive: true });
  const config = join(mkdtempSync(join(cache, "ployz-migration-config-")), "drizzle.config.ts");
  writeFileSync(config, [
    'import { defineConfig } from "drizzle-kit";',
    `export default defineConfig({ dialect: "postgresql", schema: "${resolve("src/db/schema.ts")}", out: "${folder}", dbCredentials: { url: "${databaseUrl}" } });`,
  ].join("\n"));
  await execFile(process.execPath, ["node_modules/drizzle-kit/bin.js", "migrate", "--config", config], { maxBuffer: 20 * 1024 * 1024 });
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

const [acme, other] = [randomUUID(), randomUUID()];
const [acmeProduction, otherProduction, unplaced] = [randomUUID(), randomUUID(), randomUUID()];

/** Two Organizations each have a `shop` Project with a `production` Environment; Acme also has rows for an Environment Cloud never placed. */
async function seed(client: Client) {
  await client.query("insert into organization (id, name, slug) values ($1, 'Acme', 'acme'), ($2, 'Other', 'other')", [acme, other]);
  const { rows: [person] } = await client.query<{ id: string }>("insert into \"user\" (email, name) values ('ada@example.test', 'Ada') returning id");
  await client.query(`insert into environment_place (organization_id, environment_id, namespace, project, environment) values
    ($1, $3, 'shop-production', 'shop', 'production'), ($2, $4, 'shop-production', 'shop', 'production')`, [acme, other, acmeProduction, otherProduction]);
  for (const [organization, environment] of [[acme, acmeProduction], [other, otherProduction], [acme, unplaced]] as const) {
    await client.query("insert into uptime_check (organization_id, name, url, environment_id, service_id) values ($1, 'web', 'https://web.test/', $2, 'web-id')", [organization, environment]);
    await client.query("insert into analytics_site (organization_id, environment_id, enabled) values ($1, $2, true)", [organization, environment]);
    await client.query("insert into analytics_salt (organization_id, environment_id, day, salt) values ($1, $2, '2026-12-18', '\\x00')", [organization, environment]);
    await client.query("insert into analytics_goal (environment_id, name, path_pattern) values ($1, 'Signup', '/signup')", [environment]);
    await client.query("insert into environment_canvas_group (organization_id, environment_id, name) values ($1, $2, 'Backend')", [organization, environment]);
    await client.query(`insert into environment_canvas_node_position (organization_id, environment_id, resource_type, resource_id, x, y)
      values ($1, $2, 'service', 'web-id', 1, 2)`, [organization, environment]);
  }
  for (const [name, environment] of [["scoped", acmeProduction], ["lost", unplaced], ["unscoped", null]] as const) {
    await client.query(`insert into organization_token (organization_id, user_id, name, secret_hash, expires_at, environment_id)
      values ($1, $2, $3, $3, now() + interval '1 day', $4)`, [acme, person?.id, name, environment]);
  }
}

const rows = (client: Client, table: string, columns: string) =>
  client.query(`select ${columns} from ${table} order by 1, 2`).then((result) => result.rows);

test("each row names its Environment by Namespace, per Organization, and a token held to a lost Environment is revoked", async () => {
  const name = `migration_${randomUUID().replaceAll("-", "")}`;
  const admin = inject("postgresAdminUrl");
  await withClient(admin, (client) => client.query(`create database ${name}`));
  const url = new URL(admin);
  url.pathname = `/${name}`;
  try {
    await migrate(url.href, migrationsBefore(migration));
    await withClient(url.href, seed);
    await migrate(url.href, migrations);
    await withClient(url.href, async (client) => {
      const placed = [acme, other].sort((a, b) => a.localeCompare(b)).map((organization) => [organization, "shop--production"]);
      const byOrganization = (found: ReadonlyArray<{ organization_id: string; namespace: string }>) =>
        found.map((row) => [row.organization_id, row.namespace]).sort(([a = ""], [b = ""]) => a.localeCompare(b));
      for (const table of ["uptime_check", "analytics_site", "analytics_salt", "analytics_goal", "environment_canvas_group", "environment_canvas_node_position"]) {
        expect(byOrganization(await rows(client, table, "organization_id::text, namespace")), table).toEqual(placed);
      }
      expect(await rows(client, "organization_token", "name, namespace")).toEqual([
        { name: "scoped", namespace: "shop--production" },
        { name: "unscoped", namespace: null },
      ]);
      const { rows: [left] } = await client.query("select to_regclass('public.environment_place') as place");
      expect(left?.place).toBeNull();
    });
  } finally {
    await withClient(admin, (client) => client.query(`drop database if exists ${name} with (force)`));
  }
}, 120_000);
