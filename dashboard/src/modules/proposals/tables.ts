import { sql } from "drizzle-orm";
import { boolean, check, index, jsonb, pgTable, text, timestamp, uuid } from "drizzle-orm/pg-core";
import { createdAt, sqlStringLiterals, updatedAt } from "#/db/tables";
import type { Caller, CredentialKind } from "#/modules/identity/actor";
import { user } from "#/modules/identity/tables";
import { organization } from "#/modules/organization/tables";
import { PROPOSAL_STATUSES, type ProposalHalt, type ProposalStatus, type ProposalStep } from "#/modules/proposals/proposal";

/**
 * An agent's ordered plan, which a person approves at once: restarts, stops and starts in one Environment, a Deploy, or
 * one call that needs a person. A call in no Environment, such as a Server's removal, has no place. Only its asker,
 * through the credential that staged it, adds steps, and each step runs as them.
 */
export const operationProposals = pgTable(
  "operation_proposals",
  {
    id: uuid("id").primaryKey().defaultRandom(),
    organizationId: uuid("organization_id")
      .notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    environmentId: text("environment_id"),
    project: text("project"),
    environment: text("environment"),
    namespace: text("namespace"),
    requestedByUserId: uuid("requested_by_user_id").references(() => user.id, { onDelete: "set null" }),
    credentialKind: text("credential_kind").notNull().$type<CredentialKind>(),
    credentialId: text("credential_id").notNull(),
    /** How the asker called, which an Organization rule's kind reads again before each step; null for an agent's from before. */
    via: text("via").$type<Caller["via"]>(),
    /**
     * The one Environment the staging credential may write, by ID, as a one-item list; null for every one. Rechecked
     * before each step, so a row from before tokens named their Environment by ID matches none.
     */
    callerEnvironments: jsonb("caller_environments").$type<string[] | null>(),
    steps: jsonb("steps").default([]).notNull().$type<ProposalStep[]>(),
    status: text("status").default("draft").notNull().$type<ProposalStatus>(),
    /** What the approver's passkey signed to approve it: the statement, and the body and answer that bound it. */
    bundle: jsonb("bundle"),
    approvals: jsonb("approvals"),
    halt: jsonb("halt").$type<ProposalHalt | null>(),
    reason: text("reason"),
    /** The one who asked took it back by rejecting it; any other denial leaves this false. */
    withdrawn: boolean("withdrawn").default(false).notNull(),
    decidedByUserId: uuid("decided_by_user_id").references(() => user.id, { onDelete: "set null" }),
    decidedAt: timestamp("decided_at", { mode: "date", withTimezone: true }),
    createdAt,
    updatedAt,
  },
  (table) => [
    index("operation_proposals_waiting_idx").on(table.organizationId, table.status, table.createdAt.desc()),
    check("operation_proposals_status_check", sql`${table.status} in (${sqlStringLiterals(PROPOSAL_STATUSES)})`),
    check("operation_proposals_steps_check", sql`jsonb_typeof(${table.steps}) = 'array'`),
    check("operation_proposals_reason_check", sql`${table.reason} is null or length(${table.reason}) between 1 and 1024`),
    check("operation_proposals_place_check", sql`(${table.environmentId} is null) = (${table.project} is null) and (${table.environmentId} is null) = (${table.environment} is null)`),
    check("operation_proposals_decided_check", sql`(${table.status} in ('approved', 'denied')) = (${table.decidedAt} is not null)`),
  ],
);
