import { afterAll, beforeAll, expect, it } from "vitest";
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
} satisfies Record<string, string>;

const organizationOwnedWithoutChangeLog = {
  organization_token: "A credential the dashboard never reads into the Org Store, so it needs no change log.",
  server_access: "A device's credential on one Server; never read into the Org Store, so it needs no change log.",
  machine_install_code: "An Install Code's hash and how many Servers it added, read by the add-server card as a polled Remote Read and by the enroll routes; no view reads it, so it needs no change log.",
  device_request: "A pending Device request the CLI reads by its code; no view reads it, so it needs no change log.",
  member_key_removal: "A removed member whose keys are still on some Servers, read by Members and the CLI as a Remote Read; no view reads it, so it needs no change log.",
  member_key_removal_server: "Which Servers took a member's key removal, read with it as a Remote Read; no view reads it, so it needs no change log.",
  passkey_trust_ask: "A member's ask to have their passkey trusted, read by Security as a Remote Read, never into the Org Store, so it needs no change log.",
  notification: "Operational alerts for an Organization, read by the Inbox as a polled Remote Read, never into the Org Store, so it needs no change log.",
  organization_change: "It is the Organization change log, written by the triggers on organization-owned tables.",
  agent_threads: "One member's private sidebar conversation, read only through the agent chat route; no view reads it, so it needs no change log.",
  agent_runs: "A sidebar turn's run record, read only by its own conversation; no view reads it, so it needs no change log.",
  agent_interrupts: "A sidebar turn's pending question, read only by its own conversation; no view reads it, so it needs no change log.",
  region_name: "An Organization's display names for its region keys, read by the Servers pages as a Remote Read; no view reads it into the Org Store, so it needs no change log.",
  branch_ship: "How each branch's last drive went, read only by Remote MCP; no view reads it, so it needs no change log.",
  service_pick: "Which Services a person rolled back and when, read only when a push is about to ship; no view reads it, so it needs no change log.",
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
  config_store_archive: "The dropped Config Store's drafts, Sealed variables, Deployments and builds, copied once by the migration that dropped it and read by nothing yet, so it needs no change log.",
  analytics_site: "Each Environment's analytics switch and time zone, read by the Analytics page and the salts route as Remote Reads; no view reads it, so it needs no change log.",
  analytics_goal: "A path an Environment counts as a goal, read by the Analytics page as a Remote Read; no view reads it, so it needs no change log.",
  draft_patch: "An Environment's unsigned staging and the proposals waiting for a person, read by the CLI's drafts routes, the Drafts page as a Remote Read and Remote MCP; no view reads it, so it needs no change log.",
  visitor_key: "The key Remote MCP reads an Organization's Servers with, read only when Remote MCP opens a session and by the Agents settings; no view reads it, so it needs no change log.",
  analytics_salt: "The daily salts that hash visitors, read only by the salts route and the sweep that forgets closed days; no view reads it, so it needs no change log.",
} satisfies Record<string, string>;

let harness: PostgresTestHarness;

beforeAll(async () => {
  harness = await startPostgresTestHarness();
  // The Config Store's tables live in Cloud's database once Cloud opens the Store.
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

