import { sql } from "drizzle-orm";
import { check, index, integer, jsonb, pgTable, primaryKey, text, timestamp, uuid } from "drizzle-orm/pg-core";
import type { AgentVia, UploadedSource } from "@ployz/sdk";
import { createdAt, sqlStringLiterals } from "#/db/tables";
import type { CredentialKind } from "#/modules/identity/actor";
import { user } from "#/modules/identity/tables";
import { organization } from "#/modules/organization/tables";
import { DEPLOY_ASK_REASONS, DEPLOY_ASK_SETTLED, type AskedKey, type DeployAskReason, type DeployAskSettled } from "#/modules/deploy-asks/deploy-ask";

export const deployAsks = pgTable(
  "deploy_asks",
  {
    id: uuid("id").notNull(),
    organizationId: uuid("organization_id")
      .notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    environmentId: text("environment_id").notNull(),
    askedByUserId: uuid("asked_by_user_id").references(() => user.id, { onDelete: "cascade" }),
    credentialKind: text("credential_kind").notNull().$type<CredentialKind>(),
    credentialId: text("credential_id").notNull(),
    client: text("client").notNull(),
    via: text("via").notNull().$type<AgentVia>(),
    reason: text("reason").notNull().$type<DeployAskReason>(),
    keys: jsonb("keys").notNull().$type<AskedKey[]>(),
    upload: jsonb("upload").$type<UploadedSource | null>(),
    services: jsonb("services").notNull().default([]).$type<string[]>(),
    message: text("message"),
    afterNumber: integer("after_number"),
    settled: text("settled").$type<DeployAskSettled>(),
    settledAt: timestamp("settled_at", { mode: "date", withTimezone: true }),
    settledBy: text("settled_by"),
    deploymentId: text("deployment_id"),
    deploymentNumber: integer("deployment_number"),
    createdAt,
  },
  (table) => [
    primaryKey({ columns: [table.organizationId, table.id] }),
    index("deploy_asks_waiting_idx").on(table.organizationId, table.environmentId).where(sql`${table.settled} is null`),
    index("deploy_asks_created_idx").on(table.organizationId, table.createdAt.desc()),
    index("deploy_asks_settled_idx").on(table.organizationId, table.settledAt.desc()),
    check("deploy_asks_reason_check", sql`${table.reason} in (${sqlStringLiterals(DEPLOY_ASK_REASONS)})`),
    check("deploy_asks_settled_check", sql`${table.settled} is null or ${table.settled} in (${sqlStringLiterals(DEPLOY_ASK_SETTLED)})`),
    check("deploy_asks_settled_at_check", sql`(${table.settled} is null) = (${table.settledAt} is null)`),
    check("deploy_asks_keys_check", sql`jsonb_typeof(${table.keys}) = 'array'`),
  ],
);

export type DeployAskRow = typeof deployAsks.$inferSelect;
