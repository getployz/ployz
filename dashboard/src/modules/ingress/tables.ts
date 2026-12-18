import { sql } from "drizzle-orm";
import { check, pgTable, text, timestamp, uuid } from "drizzle-orm/pg-core";
import { createdAt, sqlStringLiterals, updatedAt } from "#/db/tables";
import { organization } from "#/modules/organization/tables";
const CLOUDFLARE_SETUP_STATES = ["setting_up", "set_up", "active", "left"] as const;
type CloudflareSetupState = (typeof CLOUDFLARE_SETUP_STATES)[number];

const timestamptz = (name: string) => timestamp(name, { mode: "date", withTimezone: true });

/**
 * The Organization's Cloudflare tunnel as setup left it, and whether the Cluster Domain's source is its zone. It holds no
 * Cloudflare credential: the API token setup used is forgotten, and the tunnel's own token is sealed in the Cluster.
 * `setting_up`: a setup reserved the Cluster, under the lock a switch takes, and has no tunnel yet; `updated_at` is its
 * reservation, and one older than `SETUP_STALE_MS` belongs to a setup that died. `set_up`: the tunnel runs beside the
 * public ports and nothing moved. `active`: generated names sit under `zone`. `left`: the Cluster went back to Public,
 * and the tunnel and wildcard record are the user's to delete in Cloudflare.
 */
export const organizationCloudflareIngress = pgTable("organization_cloudflare_ingress", {
  organizationId: uuid("organization_id").primaryKey().references(() => organization.id, { onDelete: "cascade" }),
  zone: text("zone").notNull(),
  tunnelId: text("tunnel_id"),
  tunnelName: text("tunnel_name").notNull(),
  state: text("state").notNull().$type<CloudflareSetupState>(),
  /** When the Cluster was removed under the setup holding this `setting_up` reservation: that setup puts nothing back, and drops the row once its cleanup ends. */
  clusterRemovedAt: timestamptz("cluster_removed_at"),
  createdAt,
  updatedAt,
}, (table) => [
  check("organization_cloudflare_ingress_state_check", sql`${table.state} in (${sqlStringLiterals(CLOUDFLARE_SETUP_STATES)})`),
  check("organization_cloudflare_ingress_tunnel_check", sql`(${table.state} = 'setting_up') = (${table.tunnelId} is null)`),
  check("organization_cloudflare_ingress_zone_check", sql`${table.zone} ~ '^[a-z0-9.-]+\\.[a-z0-9-]+$'`),
]);
