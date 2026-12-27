import { Schema } from "effect";
import { githubBranchNameSchema, githubExactShaSchema, githubIdSchema, githubNonEmptyStringSchema } from "#/modules/github/github-ingestion.contracts";
import { defineEvent } from "#/modules/inngest/define-event";

export const branchToShip = Schema.Struct({ repositoryId: githubIdSchema, branch: githubBranchNameSchema });
export type BranchToShip = typeof branchToShip.Type;

const serviceRef = Schema.Struct({ namespace: githubNonEmptyStringSchema, service: githubNonEmptyStringSchema });
/** A branch, and the only Services its newest commit ships to; without them, every one its rules cover. */
const branchBuild = Schema.Struct({ ...branchToShip.fields, services: Schema.optional(Schema.Array(serviceRef)) });
export type BranchBuild = typeof branchBuild.Type;

/** How long one drive's run may take before Inngest cancels it. */
export const DRIVE_LIMIT_HOURS = 2;

const signedPlan = {
  namespace: githubNonEmptyStringSchema,
  specs: Schema.Array(Schema.Unknown),
  versions: Schema.Array(Schema.Unknown),
  removals: Schema.optional(Schema.Array(githubNonEmptyStringSchema)),
  /** Each new Volume's first copy, by its name on the Server, on the Server its signed birth names. */
  firstCopies: Schema.optional(Schema.Record(Schema.String, Schema.String)),
  /** The staged Patch the plan ships, which leaves staging once every Server ran the plan under its lease. */
  shipped: Schema.optional(Schema.String),
  /** When a person handed it over, by the database's clock in Unix milliseconds. */
  handedAt: Schema.optional(Schema.Number),
  /** What was deployed of the same staged fields before this plan was signed, the newest last. What they set isn't someone else's change. */
  after: Schema.optional(Schema.Array(Schema.String)),
};

/**
 * What one drive asks. A signed plan carries specs and the versions a person signed for them. `signed_rules` hands out
 * the automatic deploy rules a person signed and deploys nothing: its run then queues the plan signed beside them as a
 * `signed` drive of its own. A push names the commit and the installation Cloud reads it through; a head ships the
 * newest commit of a branch, read when its turn comes; a tag follow names nothing.
 *
 * A worker ignores a field it doesn't know and refuses a kind it doesn't know. During a rollout an older worker can take
 * over any run, so a kind it refuses never stops or starts a Service itself, and a plan never needs a field it ignores.
 */
export const DriveAsk = Schema.Union([
  Schema.Struct({
    kind: Schema.Literal("signed"),
    ...signedPlan,
    /** Branches whose newest commit ships once this plan's Deploy landed: those of the rules a Server took beside it. */
    ships: Schema.optional(Schema.Array(branchBuild)),
    /**
     * The branches of the rules signed beside this plan. What a push shipped and the plan takes the place of ships again
     * once the plan is done, because the plan names the image the person saw.
     */
    overtakes: Schema.optional(Schema.Array(branchToShip)),
  }),
  Schema.Struct({
    kind: Schema.Literal("signed_rules"),
    /** Rules handed to every Server they name, each with its Services' specs. */
    rules: Schema.Array(Schema.Unknown).check(Schema.isMinLength(1)),
    /** The plan signed beside them; with none, what ships goes straight away. */
    plan: Schema.optional(Schema.Struct(signedPlan)),
    /** The branches of Services added from GitHub, which alone ship; without it, every branch of the rules does. */
    builds: Schema.optional(Schema.Array(branchBuild)),
  }),
  Schema.Struct({
    kind: Schema.Literal("push"),
    installationId: githubIdSchema,
    repositoryId: githubIdSchema,
    repository: githubNonEmptyStringSchema,
    branch: githubBranchNameSchema,
    commit: githubExactShaSchema,
    /** When Cloud heard of it, by the database's clock in Unix milliseconds. */
    sentAt: Schema.optional(Schema.Number),
  }),
  Schema.Struct({ kind: Schema.Literal("head"), ...branchBuild.fields }),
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

/** The key of the drive that ships `branch` once the drive `after` is done. */
export const headKey = (after: string, { repositoryId, branch }: BranchToShip) => `${after}:head:${repositoryId}:${branch}`;

/** The key of the plan queued once the rules signed beside it are handed out by the drive `rules`. */
export const planKey = (rules: string) => `${rules}:plan`;

/** Pushes to one branch run one at a time, in the order they came, so an older commit never lands last. */
export const branchLane = (organizationId: string, repositoryId: number, branch: string) =>
  `${organizationId}:push:${repositoryId}:${branch}`;

/** The plans signed for one Environment run one at a time, in the order they were signed, so the last one a person sent lands last. */
export const signedLane = (organizationId: string, namespace: string) => `${organizationId}:signed:${namespace}`;
