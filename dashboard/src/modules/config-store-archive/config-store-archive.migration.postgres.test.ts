import { randomUUID } from "node:crypto";
import { execFile as execFileCallback } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { Client } from "pg";
import { describe, expect, inject, test } from "vitest";

const execFile = promisify(execFileCallback);
const migration = "20261218172213_drop_config_store";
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

async function withDatabase(use: (url: string) => Promise<void>) {
  const name = `migration_${randomUUID().replaceAll("-", "")}`;
  const admin = inject("postgresAdminUrl");
  await withClient(admin, (client) => client.query(`create database ${name}`));
  const url = new URL(admin);
  url.pathname = `/${name}`;
  try {
    await use(url.href);
  } finally {
    await withClient(admin, (client) => client.query(`drop database if exists ${name} with (force)`));
  }
}

// The Config Store's tables as its last migration left them, reduced to the ones the archive reads.
const storeTables = {
  config_project: `CREATE TABLE config_project (id TEXT PRIMARY KEY, organization_id TEXT NOT NULL, name TEXT NOT NULL, default_environment_id TEXT NOT NULL, created_at BIGINT)`,
  config_environment: `CREATE TABLE config_environment (id TEXT PRIMARY KEY, organization_id TEXT NOT NULL, project_id TEXT NOT NULL REFERENCES config_project (id) ON DELETE CASCADE,
    name TEXT NOT NULL, working_revision BIGINT NOT NULL, working TEXT NOT NULL)`,
  config_namespace: `CREATE TABLE config_namespace (organization_id TEXT NOT NULL, namespace TEXT NOT NULL, environment_id TEXT NOT NULL UNIQUE REFERENCES config_environment (id) ON DELETE CASCADE,
    PRIMARY KEY (organization_id, namespace))`,
  config_saved: `CREATE TABLE config_saved (environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE, revision BIGINT NOT NULL, organization_id TEXT NOT NULL,
    intent TEXT NOT NULL, message TEXT, saved_by TEXT, saved_at BIGINT, accepted_losses TEXT, value_changes TEXT, PRIMARY KEY (environment_id, revision))`,
  config_staged: `CREATE TABLE config_staged (environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE, key TEXT NOT NULL, staged_by TEXT NOT NULL, at BIGINT NOT NULL,
    PRIMARY KEY (environment_id, key))`,
  config_service_policy: `CREATE TABLE config_service_policy (environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE, service_id TEXT NOT NULL,
    organization_id TEXT NOT NULL, policy TEXT NOT NULL, PRIMARY KEY (environment_id, service_id))`,
  config_sealed_variable: `CREATE TABLE config_sealed_variable (environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE, service_id TEXT NOT NULL, variable_id TEXT NOT NULL,
    key TEXT NOT NULL, PRIMARY KEY (environment_id, service_id, variable_id, key))`,
  config_registry_login: `CREATE TABLE config_registry_login (environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE, service_id TEXT NOT NULL, organization_id TEXT NOT NULL,
    login TEXT NOT NULL, PRIMARY KEY (environment_id, service_id))`,
  config_deployment: `CREATE TABLE config_deployment (id TEXT PRIMARY KEY, organization_id TEXT NOT NULL, environment_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
    number BIGINT NOT NULL, status TEXT NOT NULL, saved_revision BIGINT NOT NULL, services TEXT NOT NULL, nodes TEXT NOT NULL, namespace TEXT NOT NULL, run TEXT NOT NULL,
    credentials TEXT NOT NULL, logins TEXT NOT NULL DEFAULT '{}', admitted BIGINT NOT NULL, admitted_by TEXT, admitted_by_user TEXT, staged_by TEXT, ended BIGINT, ran TEXT)`,
  config_deployment_row: `CREATE TABLE config_deployment_row (deployment_id TEXT NOT NULL REFERENCES config_deployment (id) ON DELETE CASCADE, service TEXT NOT NULL, machine TEXT NOT NULL,
    organization_id TEXT NOT NULL, server TEXT NOT NULL, state TEXT NOT NULL, history TEXT, PRIMARY KEY (deployment_id, service, machine))`,
  config_deployment_step: `CREATE TABLE config_deployment_step (deployment_id TEXT NOT NULL REFERENCES config_deployment (id) ON DELETE CASCADE, name TEXT NOT NULL, service TEXT NOT NULL,
    organization_id TEXT NOT NULL, started BIGINT NOT NULL, ended BIGINT, PRIMARY KEY (deployment_id, name, service))`,
  config_build: `CREATE TABLE config_build (deployment_id TEXT NOT NULL REFERENCES config_deployment (id) ON DELETE CASCADE, service TEXT NOT NULL, organization_id TEXT NOT NULL,
    commit_sha TEXT, status TEXT NOT NULL, message TEXT, log TEXT NOT NULL, github TEXT, started BIGINT, finished BIGINT, PRIMARY KEY (deployment_id, service))`,
  config_migration: `CREATE TABLE config_migration (name TEXT PRIMARY KEY)`,
};

// A Store from before the migrations that added these tables.
const laterTables = ["config_staged", "config_deployment_step", "config_registry_login"];

function storeSchema(without: string[] = []) {
  return Object.entries(storeTables).filter(([name]) => !without.includes(name)).map(([, create]) => `${create};`).join("\n");
}

// Spacing, key order and escapes a JSON round trip would change, so only an untouched copy keeps them.
const sealed = `{"kind":"secret",  "encryptedValue":{"value":{"sealed":"AAECAwQF\\/Bg==","key":"K"},"sealedFor":"00000000-0000-4000-8000-000000000002"}}`;
const working = `{"services":[{"id":"svc","variables":[{"id":"v","key":"K","value":${sealed}}]}],  "note":"caf\u00e9 \\u00e9"}`;
const login = `{"sealed":"bG9naW4=\\n","host":"ghcr.io" }`;
const policy = `{"autoDeploy":true, "waitForCi":false,"watchPaths":["web/**"],"preferredBuilder":"m1"}`;
const log = "step 1\\n\u001b[32mok\u001b[0m\n";

describe("Config Store archive migration", () => {
  test("archives every draft, Sealed variable and Deployment byte for byte before it drops the Config Store", async () => {
    await withDatabase(async (url) => {
      await migrate(url, migrationsBefore(migration));
      const organization = randomUUID();
      const gone = randomUUID();
      await withClient(url, async (client) => {
        await client.query(`insert into organization (id, name, slug) values ($1, 'Acme', 'acme')`, [organization]);
        await client.query(storeSchema());
        await client.query(
          `insert into config_project (id, organization_id, name, default_environment_id) values ('p', $1, 'shop', 'e'), ('q', $2, 'old', 'f')`,
          [organization, gone],
        );
        await client.query(
          `insert into config_environment (id, organization_id, project_id, name, working_revision, working) values ('e', $1, 'p', 'production', 7, $3), ('f', $2, 'q', 'production', 1, '{}')`,
          [organization, gone, working],
        );
        await client.query(`insert into config_namespace values ($1, 'shop-production', 'e')`, [organization]);
        await client.query(
          `insert into config_saved (environment_id, revision, organization_id, intent, message, saved_by, saved_at) values ('e', 3, $1, $2, 'ship', 'ada', 1700000000)`,
          [organization, working],
        );
        await client.query(`insert into config_staged values ('e', 'svc/K', 'ada', 1700000100)`);
        await client.query(`insert into config_sealed_variable values ('e', 'svc', 'v', 'K')`);
        await client.query(`insert into config_registry_login values ('e', 'svc', $1, $2)`, [organization, login]);
        await client.query(
          `insert into config_deployment (id, organization_id, environment_id, number, status, saved_revision, services, nodes, namespace, run, credentials, logins, admitted, admitted_by, admitted_by_user)
           values ('d', $1, 'e', 1, 'succeeded', 3, '[]', '[]', 'shop-production', '{}', '{}', $2, 1700000200, 'Ada', 'user-ada'),
                  ('x', $3, 'f', 1, 'failed', 1, '[]', '[]', 'old-production', '{}', '{}', '{}', 1600000000, null, null)`,
          [organization, login, gone],
        );
        await client.query(`insert into config_deployment_row values ('d', 'svc', 'm1', $1, 's1', 'running', '["starting","running"]')`, [organization]);
        await client.query(`insert into config_deployment_step values ('d', 'build', 'svc', $1, 1700000200000, 1700000260000)`, [organization]);
        await client.query(`insert into config_service_policy values ('e', 'svc', $1, $2)`, [organization, policy]);
        await client.query(
          `insert into config_build (deployment_id, service, organization_id, commit_sha, status, log, started) values ('d', 'svc', $1, 'abc123', 'built', $2, 1700000210)`,
          [organization, log],
        );
      });

      await migrate(url, migrations);

      await withClient(url, async (client) => {
        const archived = (await client.query(
          `select organization_id, kind, source, source_key, environment_id, project, environment, namespace, service, author, at::int from config_store_archive order by source, source_key`,
        )).rows;
        const place = { organization_id: organization, environment_id: "e", project: "shop", environment: "production", namespace: "shop-production" };
        expect(archived).toEqual([
          { ...place, kind: "deploy", source: "config_build", source_key: `["d", "svc"]`, service: "svc", author: null, at: 1700000210 },
          { ...place, kind: "deploy", source: "config_deployment", source_key: `["d"]`, service: null, author: "user-ada", at: 1700000200 },
          { ...place, kind: "draft", source: "config_environment", source_key: `["e"]`, service: null, author: null, at: null },
          { ...place, kind: "sealed", source: "config_registry_login", source_key: `["e", "svc"]`, service: "svc", author: null, at: null },
          { ...place, kind: "draft", source: "config_saved", source_key: `["e", 3]`, service: null, author: "ada", at: 1700000000 },
          { ...place, kind: "sealed", source: "config_sealed_variable", source_key: `["e", "svc", "v", "K"]`, service: "svc", author: null, at: null },
          { ...place, kind: "draft", source: "config_service_policy", source_key: `["e", "svc"]`, service: "svc", author: null, at: null },
          { ...place, kind: "draft", source: "config_staged", source_key: `["e", "svc/K"]`, service: null, author: "ada", at: 1700000100 },
        ]);

        const text = async (source: string, field: string) => (await client.query(
          `select payload->>$2 as value from config_store_archive where source = $1`,
          [source, field],
        )).rows[0].value;
        expect(await text("config_environment", "working")).toBe(working);
        expect(await text("config_saved", "intent")).toBe(working);
        expect(await text("config_registry_login", "login")).toBe(login);
        expect(await text("config_deployment", "logins")).toBe(login);
        expect(await text("config_service_policy", "policy")).toBe(policy);
        expect(await text("config_build", "log")).toBe(log);
        expect(await text("config_build", "commit_sha")).toBe("abc123");
        const deployment = (await client.query(`select payload from config_store_archive where source = 'config_deployment'`)).rows[0].payload;
        expect(deployment.rows).toEqual([expect.objectContaining({ service: "svc", machine: "m1", state: "running", history: '["starting","running"]' })]);
        expect(deployment.steps).toEqual([expect.objectContaining({ name: "build", started: 1700000200000, ended: 1700000260000 })]);

        const left = (await client.query(`select tablename from pg_tables where schemaname = 'public' and tablename like 'config\\_%' order by tablename`)).rows;
        expect(left).toEqual([{ tablename: "config_store_archive" }]);
      });
    });
  }, 120_000);

  test("archives a Store from before its staged, Deployment step and registry login tables, then drops it", async () => {
    await withDatabase(async (url) => {
      await migrate(url, migrationsBefore(migration));
      const organization = randomUUID();
      await withClient(url, async (client) => {
        await client.query(`insert into organization (id, name, slug) values ($1, 'Acme', 'acme')`, [organization]);
        await client.query(storeSchema(laterTables));
        await client.query(`insert into config_project (id, organization_id, name, default_environment_id) values ('p', $1, 'shop', 'e')`, [organization]);
        await client.query(
          `insert into config_environment (id, organization_id, project_id, name, working_revision, working) values ('e', $1, 'p', 'production', 1, $2)`,
          [organization, working],
        );
        await client.query(
          `insert into config_deployment (id, organization_id, environment_id, number, status, saved_revision, services, nodes, namespace, run, credentials, admitted)
           values ('d', $1, 'e', 1, 'succeeded', 1, '[]', '[]', 'shop-production', '{}', '{}', 1700000200)`,
          [organization],
        );
      });

      await migrate(url, migrations);

      await withClient(url, async (client) => {
        expect((await client.query(`select source, source_key from config_store_archive order by source`)).rows).toEqual([
          { source: "config_deployment", source_key: `["d"]` },
          { source: "config_environment", source_key: `["e"]` },
        ]);
        const deployment = (await client.query(`select payload from config_store_archive where source = 'config_deployment'`)).rows[0].payload;
        expect(deployment.rows).toEqual([]);
        expect(deployment.steps).toEqual([]);
        const left = (await client.query(`select tablename from pg_tables where schemaname = 'public' and tablename like 'config\\_%' order by tablename`)).rows;
        expect(left).toEqual([{ tablename: "config_store_archive" }]);
      });
    });
  }, 120_000);

  test("migrates a database the Config Store never ran on and archives nothing", async () => {
    await withDatabase(async (url) => {
      await migrate(url, migrations);
      await withClient(url, async (client) => {
        expect((await client.query(`select count(*)::int as count from config_store_archive`)).rows).toEqual([{ count: 0 }]);
      });
    });
  }, 120_000);
});
