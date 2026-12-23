import { Schema } from "effect";
import { githubBranchNameSchema, githubExactShaSchema, githubIdSchema, githubNonEmptyStringSchema } from "#/modules/github/github-ingestion.contracts";
import { defineEvent } from "#/modules/inngest/define-event";

/**
 * What one drive asks. A signed plan carries specs and the versions a person signed for them;
 * a push names the commit and the installation Cloud reads it through; a tag follow names nothing.
 */
export const DriveAsk = Schema.Union([
  Schema.Struct({
    kind: Schema.Literal("signed"),
    namespace: githubNonEmptyStringSchema,
    specs: Schema.Array(Schema.Unknown),
    versions: Schema.Array(Schema.Unknown),
    removals: Schema.optional(Schema.Array(githubNonEmptyStringSchema)),
    /** Each new Volume's first copy, by its name on the Server, on the Server its signed birth names. */
    firstCopies: Schema.optional(Schema.Record(Schema.String, Schema.String)),
    /** The staged Patch the plan ships, which leaves staging once every Server ran the plan under its lease. */
    shipped: Schema.optional(Schema.String),
  }),
  Schema.Struct({
    kind: Schema.Literal("push"),
    installationId: githubIdSchema,
    repositoryId: githubIdSchema,
    repository: githubNonEmptyStringSchema,
    branch: githubBranchNameSchema,
    commit: githubExactShaSchema,
  }),
  Schema.Struct({ kind: Schema.Literal("follow") }),
]);
export type DriveAsk = typeof DriveAsk.Type;

/**
 * One drive in one Organization. `key` names the request it answers (a webhook delivery, a hand-off, a follow slot), so
 * sending it again for that request starts nothing new. Drives in one `lane` run one at a time.
 */
export const driveRequested = defineEvent({
  name: "driver/deploy.requested",
  schema: Schema.Struct({
    organizationId: githubNonEmptyStringSchema, key: githubNonEmptyStringSchema, lane: githubNonEmptyStringSchema, ask: DriveAsk,
    /** How many times this drive has waited out the read limit. */
    waits: Schema.optional(Schema.Int),
  }),
  id: ({ organizationId, key, waits }) => `drive:${organizationId}:${key}${waits === undefined ? "" : `:waited-${waits}`}`,
});
