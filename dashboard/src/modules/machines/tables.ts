import type { EnrollmentAssignment, MachineId, MachineName } from "@ployz/sdk";
import { createdAt, type EncryptedSecretValue, updatedAt } from "#/db/tables";
import { MACHINE_ID_SQL } from "#/lib/schema";
import { user } from "#/modules/identity/tables";

import type { SetupFailure } from "#/modules/machines/add-server/setup-failure";

import { organization } from "#/modules/organization/tables";

import { sql } from "drizzle-orm";

import { boolean, check, foreignKey, index, integer, jsonb, pgTable, primaryKey, text, timestamp, uniqueIndex, uuid } from "drizzle-orm/pg-core";

/** Backend-only connection metadata; neither membership nor live presence. */
export const organizationMachine = pgTable(
  "organization_machine",
  {
    organizationId: uuid("organization_id")
      .notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    machineId: text("machine_id").notNull().$type<MachineId>(),
    clusterKey: text("cluster_key").notNull(),
    encryptedCapability: jsonb("encrypted_capability").notNull().$type<EncryptedSecretValue>(),
    /** The Machine's management public key, hex; the first half of its capability. Verifies its signed pushes. */
    managementIdentity: text("management_identity"),
    /** The push URL this Machine last confirmed it holds; null until Cloud has set it since the capability was published. */
    pushTarget: text("push_target"),
    /** The Server's name as it enrolled or the Cluster last reported it; null until Cloud has seen either. */
    machineName: text("machine_name").$type<MachineName>(),
    isDialEntry: boolean("is_dial_entry").default(false).notNull(),
    /** When Cloud last accepted an OTLP batch from this Machine, kept to within 30 seconds; null until it first reported. */
    observeSeenAt: timestamp("observe_seen_at", { mode: "date", withTimezone: true }),
    createdAt,
    updatedAt,
  },
  (table) => [
    primaryKey({
      columns: [table.organizationId, table.machineId],
    }),
    index("organization_machine_machine_idx").on(table.machineId),
    uniqueIndex("organization_machine_one_dial_entry_idx")
      .on(table.organizationId)
      .where(sql`${table.isDialEntry}`),
    check("organization_machine_cluster_key_check", sql`${table.clusterKey} ~ '^[0-9a-f]{64}$'`),
    check(
      "organization_machine_id_format_check",
      sql`${table.machineId} ~ '${sql.raw(MACHINE_ID_SQL)}'`,
    ),
    check("organization_machine_management_identity_check", sql`${table.managementIdentity} ~ '^[0-9a-f]{64}$'`),
  ],
);

/**
 * Server Access: one Server's `cli-<id>` Management Client held for one signed-in device or Organization Token.
 * A row without a capability is a claim while its Set is in flight, so one credential Sets one Server once at a
 * time. A revoked row keeps no capability and stays until its Server confirms the Clear. `claim` names the request
 * whose Set or Clear is in flight on the slot, so no two act on it at once and a late one touches nothing; a row
 * with no claim is open to the next one.
 */
export const serverAccess = pgTable(
  "server_access",
  {
    organizationId: uuid("organization_id").notNull(),
    machineId: text("machine_id").notNull().$type<MachineId>(),
    // No foreign keys to the credential or its user: a pending revocation outlives both.
    credentialId: uuid("credential_id").notNull(),
    credentialKind: text("credential_kind").notNull().$type<"session" | "token">(),
    userId: uuid("user_id").notNull(),
    encryptedCapability: jsonb("encrypted_capability").$type<EncryptedSecretValue>(),
    claim: text("claim"),
    revokedAt: timestamp("revoked_at", { mode: "date", withTimezone: true }),
    createdAt,
    updatedAt,
  },
  (table) => [
    primaryKey({ columns: [table.organizationId, table.credentialId, table.machineId] }),
    // Pairing removal clears every `cli-` slot on its Servers, so these rows go with the Server.
    foreignKey({
      name: "server_access_organization_machine_fkey",
      columns: [table.organizationId, table.machineId],
      foreignColumns: [organizationMachine.organizationId, organizationMachine.machineId],
    }).onDelete("cascade"),
    index("server_access_credential_idx").on(table.credentialId),
    check("server_access_credential_kind_check", sql`${table.credentialKind} in ('session', 'token')`),
    check("server_access_revoked_shape_check",
      sql`${table.revokedAt} is null or ${table.encryptedCapability} is null`),
  ],
);

export const machineEnrollmentToken = pgTable(
  "machine_enrollment_token",
  {
    id: uuid("id").defaultRandom().primaryKey(),
    organizationId: uuid("organization_id")
      .notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    tokenHash: text("token_hash").notNull(),
    createdByUserId: uuid("created_by_user_id")
      .notNull()
      .references(() => user.id, { onDelete: "restrict" }),
    expiresAt: timestamp("expires_at", {
      mode: "date",
      withTimezone: true,
    }).notNull(),
    /** The first Server that completed enrollment with this token. */
    joinedMachineId: text("joined_machine_id").$type<MachineId>(),
    /** The one Machine identity that may use this token; set before the Pairing secret is handed out. */
    claimedMachineId: text("claimed_machine_id").$type<MachineId>(),
    /** The claimant's WireGuard and Waypost public keys, in that order, encoded together in base64. */
    claimedPublicKey: text("claimed_public_key"),
    /** The name the claimant enrolled with; null for a claim from before Cloud kept names. */
    claimedName: text("claimed_name").$type<MachineName>(),
    claimedAt: timestamp("claimed_at", { mode: "date", withTimezone: true }),
    /** The Server chosen for the first Register and the pairing generation at that time. */
    joinDrafter: jsonb("join_drafter").$type<{ generation: string; machineId: MachineId }>(),
    /** Minted with Cloudflare Tunnel chosen: a Server that founds with it starts the Cluster with ports 80 and 443 closed. */
    ingressClosed: boolean("ingress_closed").default(false).notNull(),
    installCodeId: uuid("install_code_id").references(() => machineInstallCode.id, { onDelete: "cascade" }),
    setupStartedAt: timestamp("setup_started_at", { mode: "date", withTimezone: true }),
    setupFailure: jsonb("setup_failure").$type<SetupFailure>(),
    createdAt,
    updatedAt,
  },
  (table) => [
    uniqueIndex("machine_enrollment_token_hash_idx").on(table.tokenHash),
    index("machine_enrollment_token_install_code_idx").on(table.installCodeId),
    check("machine_enrollment_token_claim_check", sql`(${table.claimedMachineId} is null) = (${table.claimedPublicKey} is null)
      and (${table.claimedMachineId} is null) = (${table.claimedAt} is null)`),
    index("machine_enrollment_token_organization_idx").on(
      table.organizationId,
    ),
    check(
      "machine_enrollment_token_hash_check",
      sql`${table.tokenHash} ~ '^[0-9a-f]{64}$'`,
    ),
  ],
);

/**
 * The code an Install Line's `join` carries: a short token, then the fingerprint of the `pk1_` key the Server trusts. A
 * Server trades it for its own enrollment token, up to `servers` times until it expires.
 */
export const machineInstallCode = pgTable(
  "machine_install_code",
  {
    id: uuid("id").defaultRandom().primaryKey(),
    organizationId: uuid("organization_id").notNull().references(() => organization.id, { onDelete: "cascade" }),
    createdByUserId: uuid("created_by_user_id").notNull().references(() => user.id, { onDelete: "restrict" }),
    codeHash: text("code_hash").notNull(),
    encryptedCode: jsonb("encrypted_code").$type<EncryptedSecretValue>(),
    /** The code's second half: the first 80 bits of the SHA-256 of `lineKey`, as 16 base32 digits. */
    keyFingerprint: text("key_fingerprint").notNull(),
    lineKey: text("line_key").notNull(),
    servers: integer("servers").notNull(),
    claimed: integer("claimed").default(0).notNull(),
    ingressClosed: boolean("ingress_closed").default(false).notNull(),
    /** Copied from the dashboard: a later card leaves it alone, since a script may still run it. */
    copiedAt: timestamp("copied_at", { mode: "date", withTimezone: true }),
    revokedAt: timestamp("revoked_at", { mode: "date", withTimezone: true }),
    expiresAt: timestamp("expires_at", { mode: "date", withTimezone: true }).notNull(),
    createdAt,
    updatedAt,
  },
  (table) => [
    uniqueIndex("machine_install_code_hash_idx").on(table.codeHash),
    index("machine_install_code_fingerprint_idx").on(table.keyFingerprint),
    index("machine_install_code_organization_idx").on(table.organizationId),
    check("machine_install_code_hash_check", sql`${table.codeHash} ~ '^[0-9a-f]{64}$'`),
    check("machine_install_code_servers_check", sql`${table.servers} between 1 and 100 and ${table.claimed} between 0 and ${table.servers}`),
  ],
);

/** Cloud's allocation history, not runtime Cluster membership. */
export const enrollmentAllocation = pgTable(
  "enrollment_allocation",
  {
    organizationId: uuid("organization_id").notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    // The pairing credential identifies the current Cloud Cluster generation.
    clusterKey: text("cluster_key").notNull(),
    assignments: jsonb("assignments").notNull().$type<EnrollmentAssignment[]>(),
  },
  (table) => [
    primaryKey({ columns: [table.organizationId, table.clusterKey] }),
    check("enrollment_allocation_cluster_key_check", sql`${table.clusterKey} ~ '^[0-9a-f]{64}$'`),
    check("enrollment_allocation_assignments_check", sql`jsonb_typeof(${table.assignments}) = 'array'`),
  ],
);

export const clusterSealingKey = pgTable(
  "cluster_sealing_key",
  {
    organizationId: uuid("organization_id").notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    clusterKey: text("cluster_key").notNull(),
    publicKey: text("public_key").notNull(),
    /** The key new values seal to once a Server of this Cluster reported one, after activation. It never goes back. */
    recipientPublicKey: text("recipient_public_key"),
    createdAt,
  },
  (table) => [
    primaryKey({ columns: [table.organizationId, table.clusterKey] }),
    check("cluster_sealing_key_cluster_key_check", sql`${table.clusterKey} ~ '^[0-9a-f]{64}$'`),
    check("cluster_sealing_key_public_key_check", sql`${table.publicKey} ~ '^[A-Za-z0-9+/]{43}=$'`),
    check("cluster_sealing_key_recipient_public_key_check", sql`${table.recipientPublicKey} ~ '^[A-Za-z0-9+/]{43}=$'`),
  ],
);

/**
 * The one Organization a Sealing public key is recorded for. The first to record it keeps it; that Organization's later
 * pairings of the same Cluster record it again, and another Organization's report of it is refused.
 */
export const sealingKeyOwner = pgTable(
  "sealing_key_owner",
  {
    publicKey: text("public_key").primaryKey(),
    organizationId: uuid("organization_id").notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    createdAt,
  },
  (table) => [
    check("sealing_key_owner_public_key_check", sql`${table.publicKey} ~ '^[A-Za-z0-9+/]{43}=$'`),
  ],
);

export const clusterSealingKeyGenerator = pgTable(
  "cluster_sealing_key_generator",
  {
    organizationId: uuid("organization_id").notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    clusterKey: text("cluster_key").notNull(),
    machineId: text("machine_id").notNull().$type<MachineId>(),
    createdAt,
  },
  (table) => [
    primaryKey({ columns: [table.organizationId, table.clusterKey] }),
    check("cluster_sealing_key_generator_cluster_key_check", sql`${table.clusterKey} ~ '^[0-9a-f]{64}$'`),
    check("cluster_sealing_key_generator_machine_id_check", sql`${table.machineId} ~ '${sql.raw(MACHINE_ID_SQL)}'`),
  ],
);

export const organizationSealingKey = pgTable(
  "organization_sealing_key",
  {
    organizationId: uuid("organization_id").primaryKey()
      .references(() => organization.id, { onDelete: "cascade" }),
    publicKey: text("public_key").notNull(),
    recoveryBlob: text("recovery_blob"),
    recoveryGeneration: integer("recovery_generation").default(0).notNull(),
    /** Unused: the backup of a second key, from before Clusters kept one Sealing Key. */
    recipientPublicKey: text("recipient_public_key"),
    recipientBlob: text("recipient_blob"),
    recipientRotation: jsonb("recipient_rotation"),
    createdAt,
    updatedAt,
  },
  (table) => [
    check("organization_sealing_key_public_key_check", sql`${table.publicKey} ~ '^[A-Za-z0-9+/]{43}=$'`),
    check("organization_sealing_key_recovery_blob_check", sql`${table.recoveryBlob} ~ '^[A-Za-z0-9+/]{103}=$'`),
    check("organization_sealing_key_recipient_public_key_check", sql`${table.recipientPublicKey} ~ '^[A-Za-z0-9+/]{43}=$'`),
    check("organization_sealing_key_recipient_blob_check", sql`${table.recipientBlob} ~ '^[A-Za-z0-9+/]{103}=$'`),
    check(
      "organization_sealing_key_recipient_whole_check",
      sql`(${table.recipientPublicKey} IS NULL) = (${table.recipientBlob} IS NULL) AND (${table.recipientBlob} IS NULL) = (${table.recipientRotation} IS NULL)`,
    ),
  ],
);

/**
 * A region's display name in Ployz Cloud, by the key its Servers' `region` label holds. Only Cloud shows it: Servers
 * place by the key and never read this, so it carries no authority.
 */
export const regionName = pgTable(
  "region_name",
  {
    organizationId: uuid("organization_id")
      .notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    key: text("key").notNull(),
    name: text("name").notNull(),
    updatedAt,
  },
  (table) => [primaryKey({ columns: [table.organizationId, table.key] })],
);
