import { afterAll, beforeAll, expect, it } from "vitest";
import { sourcesOf } from "#/collections/change-sources";
import { collectionNames } from "#/collections/read.contract";
import { Effect } from "effect";
import { openCloudStore } from "#/modules/config-store/store-sdk.server";
import { storeTablesOf, storeViewNames } from "#/modules/config-store/store.change-sources";
import { changeSources } from "#/collections/change-log/change-log.sources";
import {
  type PostgresTestHarness,
  startPostgresTestHarness,
} from "#/test/postgres";

/**
 * Every row of an organization-owned table belongs to exactly one Organization,
 * directly or through its parent row, and stores it in this column. The change log
 * registry is the one list of organization-owned tables.
 */
const organizationOwned = Object.fromEntries(Object.entries(changeSources).map(([table, source]) =>
  [table, "organizationColumn" in source ? source.organizationColumn : "organization_id"]));

const notOrganizationOwned = {
  user: "Belongs to a user.",
  account: "Belongs to a user.",
  verification: "Belongs to a user.",
  device_code: "Belongs to the user who claims it; a CLI sign-in picks its Organization later.",
  session: "Belongs to a user; its active Organization doesn't make it organization-owned.",
  notification_preference: "Belongs to a user; one choice applies in every Organization.",
  notification_receipt: "Belongs to a user; per-user read and dismiss state for a notification.",
  passkey: "Belongs to a user; one passkey is theirs in every Organization.",
  user_device: "Belongs to a user; the Devices they signed in from, in every Organization.",
  github_installation: "A GitHub App installation, shared by every Organization linked to it through organization_github_installation.",
  github_repository_cache: "The repositories GitHub reports for an installation, shared by every Organization linked to it.",
  config_migration: "The Config Store's applied migrations.",
  config_volume_storage: "Storage fixed when a Deployment first targets a Volume. The Volume listing reads it as recorded_storage, and it moves only in the transaction that moves Applied State, whose change log covers the move.",
  config_volume_birth: "Where each Volume's data began, recorded with a signed version or rule. It cascades from its Environment, and only server-side reads use it, so it needs no change log.",
  config_volume_forgotten_birth: "Each birth a Volume had when its Organization forgot its Cluster, which a restore of a copy carrying it makes the Volume's birth again. It cascades from its Environment, and only server-side reads use it, so it needs no change log.",
  config_volume_first_copy: "The Server each Volume's first copy goes on, written with the Deploy Preview that places it. It cascades from its Environment, and only server-side reads use it, so it needs no change log.",
  config_staged: "Who last staged each row of an Environment's Working State, written in the transaction that moves Working State, whose change log covers it. It cascades from its Environment.",
  config_sealed_variable: "Which variables an Environment ever sealed, read only when History restores or scrubs; no view reads it, so it needs no change log.",
  config_github_attempt: "Each worker run that began running a Deployment, numbered in order, read only by the Store's own GitHub writes. It cascades from its Deployment, and no view reads it, so it needs no change log.",
  config_github_cancel: "Each GitHub run the Store owes a cancel, and the ones GitHub confirmed, keyed by run ID. It outlives its Deployment so the sweep still cancels the run, and only the sweep, a stop and a cancel read it, so it needs no change log.",
  config_github_run: "Each GitHub push run a build was handed to: when its runner took its builds in one check-in and the attempt a rerun started from, keyed by run ID. A run is GitHub's and may hold builds of several Organizations; only the check-in, a build's start and a rerun read it, so it needs no change log.",
  operation_outbox: "Events waiting for Inngest, keyed by event id; it belongs to no Organization and no view reads it.",
  uptime_region: "Display names for the probe regions, shared by every Organization and written only by the uptime checker.",
  jwks: "The keys Cloud signs agent access tokens with, shared by every Organization.",
  oauth_client: "An agent app registered to connect; one app serves every Organization its users pick.",
  oauth_resource: "The resources Cloud issues agent tokens for, shared by every Organization.",
  oauth_client_resource: "Which resources an agent app may ask for; it belongs to the app, not an Organization.",
  oauth_client_assertion: "Client assertions already spent, kept to refuse a replay; it belongs to no Organization.",
  oauth_consent: "An agent's grant names its Organization in reference_id but is read only when a token is minted or used; no view reads it, so it needs no change log.",
  oauth_consent_session: "Which browsers allowed an agent's grant, read only when a token is minted or used and when a browser signs out; no view reads it, so it needs no change log.",
  oauth_refresh_token: "An agent's refresh token, read only by the token endpoint; no view reads it, so it needs no change log.",
  oauth_access_token: "An agent's access token, read only by the token endpoint; no view reads it, so it needs no change log.",
  rate_limit: "Request counts per caller and path for auth rate limiting; it belongs to no Organization.",
  checkin_rate_limit: "Check-in counts per Fleet Token and source address for rate limiting; no view reads it, so it needs no change log.",
  rate_limit_event: "One admitted request per key, such as an agent signup's source address; it belongs to no Organization.",
  analytics_goal: "A path an Environment counts as a goal, keyed by its Environment and read as a Remote Read through it; it has no organization_id column.",
} satisfies Record<string, string>;

const organizationOwnedWithoutChangeLog = {
  organization_token: "A credential the dashboard never reads into the Org Store, so it needs no change log.",
  server_access: "A device's credential on one Server; never read into the Org Store, so it needs no change log.",
  machine_install_code: "An Install Code's hash and how many Servers it added, read by the add-server card as a polled Remote Read and by the enroll routes; no view reads it, so it needs no change log.",
  device_request: "A pending Device request the CLI reads by its code; no view reads it, so it needs no change log.",
  member_key_removal: "A removed member whose keys are still on some Servers, read by Members and the CLI as a Remote Read; no view reads it, so it needs no change log.",
  member_key_removal_server: "Which Servers took a member's key removal, read with it as a Remote Read; no view reads it, so it needs no change log.",
  passkey_trust_ask: "A member's ask to have their passkey trusted, read by Security as a Remote Read, never into the Org Store, so it needs no change log.",
  operation_proposals: "An agent's staged steps waiting on a person, read by the Agent sidebar as a polled Remote Read, never into the Org Store, so it needs no change log.",
  deploy_asks: "An agent's Deploy waiting on a person, read by the Inbox and Details as a polled Remote Read, never into the Org Store, so it needs no change log.",
  notification: "Operational alerts for an Organization, read by the Inbox as a polled Remote Read, never into the Org Store, so it needs no change log.",
  organization_change: "It is the Organization change log, written by the triggers on organization-owned tables.",
  config_create: "The Config Store's record of caller-minted IDs for replay; no view reads it, so it needs no change log.",
  deployment_run: "Which worker run owns a Deployment, read only when Inngest cancels the run; no view reads it, so it needs no change log.",
  failed_restore: "A restored Volume whose copy failed, read only when a Deploy is admitted or advanced; no view reads it, so it needs no change log.",
  volume_mirror_status: "What the last mirror sync saw of each mirror, read as a Remote Read; no view reads it, so it needs no change log.",
  config_deployment_step: "When each step of a Deployment ran, read by `deployment show` through the Store; no view reads it, so it needs no change log.",
  upload_chunk: "Source a Deployment's runner reads while it's in flight; no view reads it, so it needs no change log.",
  config_registry_credential: "Registry logins from before they were sealed. The Store emptied it, refuses every write to it, and keeps it only so an older Store deploys during a rollout. It cascades from its Environment, and no view reads it, so it needs no change log.",
  config_build_receipt: "Private build evidence only a Deployment's runner reads at claim; no view reads it, so it needs no change log.",
  config_branch: "The GitHub branch heads the Store's automation compares from; no view reads them, so they need no change log.",
  config_auto_deploy_rules: "Each Environment's signed automatic deploy rules, which the Store relays with a push's Deployment for Servers to check; no view reads them, so they need no change log.",
  config_tag_delivery: "The image each followed tag last gave each Environment, read only by the tag poller. It cascades from its Environment, and no view reads it, so it needs no change log.",
  config_service_version: "Each signed version a client posted, read only when a Deployment is claimed or a drain sends a copy's versions to its Server; no view reads it, so it needs no change log.",
  config_image_observation: "The digest a public tag pointed to when Cloud last asked its registry. The sources view reads it and asks the registry again when it's stale, so it needs no change log.",
  agent_threads: "One member's private sidebar conversation, read only through the agent chat route; no view reads it, so it needs no change log.",
  agent_runs: "A sidebar turn's run record, read only by its own conversation; no view reads it, so it needs no change log.",
  agent_interrupts: "A sidebar turn's pending question, read only by its own conversation; no view reads it, so it needs no change log.",
  operation_request: "The attempt a request key admitted, read only to answer a replayed request; no view reads it, so it needs no change log.",
  uptime_alert: "The uptime alert outbox, read only by the alert sender; no view reads it, so it needs no change log.",
  uptime_result: "Probe results, read as a Remote Read; growing history that would flood the change log.",
  uptime_result_hourly: "Hourly probe rollups, read as a Remote Read; growing history that would flood the change log.",
  observe_ingest_cursor: "The last observe push each Machine stream delivered, read to refuse a replay and, by its push time, no view reads it, so it needs no change log.",
  crash_event: "Crashes a Machine reported through its logs, read only by the crash mailer; growing history no view reads, so it needs no change log.",
  health_event: "Healthcheck changes a Machine reported through its logs; growing history read as a Remote Read, so it needs no change log.",
  cluster_sealing_key: "Each pairing's Sealing public key, read only by enrollment completion to keep the first one; no view reads it, so it needs no change log.",
  cluster_sealing_key_generator: "The Machine each pairing chose to generate its Sealing Key, read only by the Sealing Key backfill; no view reads it, so it needs no change log.",
  organization_sealing_key: "The Organization's Sealing public key and its recovery backup, read only by enrollment, to check each Server's reported key and to seed and record a founder's recovery, by the Sealing Key backfill, and by the CLI's recover and rotate routes; no view reads it, so it needs no change log.",
  organization_recovery_copy: "Each passkey's or Device's copy of the Organization's Sealing Key, read only by the copy setup and Recover server functions and the CLI's recovery-copies route; no view reads it, so it needs no change log.",
  sealing_key_owner: "The Organization each Sealing public key is recorded for, read only when a pairing records its key; no view reads it, so it needs no change log.",
  anonymous_teardown: "How long a lapsed agent sandbox has waited on its Servers, read only by its teardown; no view reads it, so it needs no change log.",
  analytics_site: "Each Environment's analytics switch and time zone, read by the Analytics page and the salts route as Remote Reads; no view reads it, so it needs no change log.",
  analytics_salt: "The daily salts that hash visitors, read only by the salts route and the sweep that forgets closed days; no view reads it, so it needs no change log.",
} satisfies Record<string, string>;

let harness: PostgresTestHarness;

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  // The Config Store's tables live in Cloud's database once Cloud opens the Store.
  await Effect.runPromise(openCloudStore(harness.databaseUrl, harness.database, "test-encryption-secret"));
}, 60_000);

afterAll(async () => {
  await harness?.stop();
});

it("classifies every table as organization-owned or excluded with a reason", async () => {
  const tables = await harness.pool.query<{ relname: string }>(`
    select relname from pg_class
    where relnamespace = 'public'::regnamespace and relkind in ('r', 'p')
    order by relname
  `);
  const classified = [
    ...Object.keys(organizationOwned), ...Object.keys(organizationOwnedWithoutChangeLog), ...Object.keys(notOrganizationOwned),
  ];
  expect(new Set(classified).size).toBe(classified.length);
  expect(tables.rows.map((row) => row.relname)).toEqual(classified.sort());
});

it("lists a table as belonging to no Organization only when it has no organization_id", async () => {
  const columns = await harness.pool.query<{ table_name: string }>(`
    select table_name from information_schema.columns
    where table_schema = 'public' and column_name = 'organization_id' and table_name = any($1::text[])
    order by table_name
  `, [Object.keys(notOrganizationOwned)]);
  expect(columns.rows.map((row) => row.table_name)).toEqual([]);
});

it("stores a non-null Organization on every organization-owned table", async () => {
  const columns = await harness.pool.query<{ table_name: string; column_name: string }>(`
    select table_name, column_name from information_schema.columns
    where table_schema = 'public' and is_nullable = 'NO'
      and (table_name, column_name) in (select * from unnest($1::text[], $2::text[]))
  `, [Object.keys(organizationOwned), Object.values(organizationOwned)]);
  expect(Object.fromEntries(columns.rows.map((row) => [row.table_name, row.column_name])))
    .toEqual(organizationOwned);
});

it("logs every change to an organization-owned table under its Organization and the key its collections share", async () => {
  const triggers = await harness.pool.query<{ table_name: string; event: string; tgargs: Buffer }>(`
    select c.relname as table_name, t.tgname as event, t.tgargs
    from pg_trigger t join pg_class c on c.oid = t.tgrelid join pg_proc p on p.oid = t.tgfoid
    where p.proname = 'organization_change_log'
  `);
  const row = (table: string, event: string, args: string[]) => `${table} ${event}(${args.join(", ")})`;
  // Arguments are the Organization column, then the one key every collection fed by the table shares.
  const expected = Object.entries(organizationOwned).flatMap(([table, organizationColumn]) =>
    ["insert", "update", "delete"].map((event) =>
      row(table, `organization_change_${event}`, [organizationColumn, ...new Map(Object.entries(changeSources)).get(table)?.key ?? []])));
  expect(triggers.rows.map((trigger) =>
    row(trigger.table_name, trigger.event, trigger.tgargs.toString("utf8").split("\0").filter(Boolean))).sort())
    .toEqual(expected.sort());
});

it("keys every source feeding a collection by its key table's key", async () => {
  const foreignKeys = await harness.pool.query<{ source: string; columns: string[]; target: string; target_columns: string[] }>(`
    select c.conrelid::regclass::text as source, c.confrelid::regclass::text as target,
      array(select a.attname::text from unnest(c.conkey) with ordinality k(n, i)
        join pg_attribute a on a.attrelid = c.conrelid and a.attnum = k.n order by k.i) as columns,
      array(select a.attname::text from unnest(c.confkey) with ordinality k(n, i)
        join pg_attribute a on a.attrelid = c.confrelid and a.attnum = k.n order by k.i) as target_columns
    from pg_constraint c where c.contype = 'f'
  `);
  const references = new Set(foreignKeys.rows.map((row) => `${row.source}(${row.columns.join(", ")}) -> ${row.target}(${row.target_columns.join(", ")})`));
  // A change to any source names the collection rows it affects only if it logs their key.
  const required = [...collectionNames.map(sourcesOf), ...storeViewNames.map(storeTablesOf)].flatMap(([keyTable, ...others]) => keyTable === undefined ? [] :
    others.map((source) => `${source}(${changeSources[source].key.join(", ")}) -> ${keyTable}(${changeSources[keyTable].key.join(", ")})`));
  expect(required.length).toBeGreaterThan(0);
  expect(required.filter((reference) => !references.has(reference))).toEqual([]);
});
