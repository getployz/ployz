import "@tanstack/react-start/server-only";
import type { Drive, DriveReport } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { organizationAccess } from "#/modules/github/github-access";
import { GithubAuthority, githubBuildWorkflowDigest, githubWorkflowTemplates } from "#/modules/github/github-authority.server";
import { GITHUB_BUILD_WORKFLOW_PATH } from "#/modules/github/github-build-workflow";
import { readGithubRepositoryContents } from "#/modules/github/github-observation.api";
import { listLinkedOrganizationIds } from "#/modules/github/github.repository";
import type { Caller } from "#/modules/identity/actor";
import { sendInngestEvent } from "#/modules/inngest/client";
import { organizationMachine } from "#/modules/machines/tables";
import { requireAccessById } from "#/modules/organization/access.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { rpcErrorCode } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { Unavailable, Validation } from "#/server/public-error";
import { type DriveAsk, driveRequested } from "./driver.events";

/** The report stays in the Inngest run's history and its log line (see `runDrive`); Cloud stores no row. */
export type DriveResult = { readonly skipped: "actions" | "unreachable" } | { readonly report: DriveReport };

/** Whether a commit's `ployz-build.yml`, as GitHub's contents API encodes it, is the rule workflow a push runs. */
export function actionsBuilds(base64: string | undefined) {
  return base64 !== undefined && githubWorkflowTemplates().get(githubBuildWorkflowDigest(Buffer.from(base64, "base64"))) === "rule";
}

/**
 * The Drive a push becomes, or null when GitHub Actions builds it: a commit whose `ployz-build.yml` is Ployz's rule
 * workflow runs it on every push and deploys straight to its Servers. Any other file, such as the dispatch-only build
 * workflow, runs nothing on a push, so a rule Server builds the commit, reading it with a token for that one
 * repository's contents.
 */
const pushDrive = Effect.fn("Driver.pushDrive")(function* (organizationId: string, ask: Extract<DriveAsk, { kind: "push" }>) {
  const access = organizationAccess(organizationId, ask.installationId);
  const file = yield* readGithubRepositoryContents(access, ask.repository, GITHUB_BUILD_WORKFLOW_PATH, ask.commit).pipe(
    Effect.map((found) => ("content" in found && found.encoding === "base64" ? found.content : undefined)),
    Effect.catchIf((error) => error._tag === "GithubObservationError" && error.code === "not_found", () => Effect.succeed(undefined)),
  );
  if (actionsBuilds(file)) return null;
  const reader = yield* (yield* GithubAuthority).readToken(ask.installationId, {
    repositoryIds: [ask.repositoryId],
    permissions: { contents: "read" },
  });
  return { kind: "push", repository_id: ask.repositoryId, branch: ask.branch, commit: ask.commit, reader } satisfies Drive;
});

function signedDrive(ask: Extract<DriveAsk, { kind: "signed" }>): Drive {
  // SAFETY: `specs` and `versions` stay `unknown` here; `client.drive` decodes the whole Drive and refuses one that doesn't parse.
  return { kind: "signed", namespace: ask.namespace, specs: ask.specs, versions: ask.versions } as Drive;
}

/** How one Deploy of a drive ended, for its run's log: specs and versions stay out of it. */
function endedOf(run: DriveReport["deploys"][number]) {
  const where = { namespace: run.namespace, rule: run.rule ?? null };
  switch (run.ended.status) {
    case "unchanged": return { ...where, status: run.ended.status };
    case "refused": return { ...where, status: run.ended.status, message: run.ended.message };
    case "deployed": return {
      ...where, status: run.ended.status, outcome: run.ended.outcome.type, partial: run.ended.partial, unreached: run.ended.unreached,
    };
  }
}

export const runDrive = Effect.fn("Driver.run")(function* (organizationId: string, ask: DriveAsk) {
  const drive: Drive | null = ask.kind === "push"
    ? yield* pushDrive(organizationId, ask)
    : ask.kind === "follow"
      ? { kind: "follow" }
      : signedDrive(ask);
  if (drive === null) {
    yield* Effect.logInfo("Drive left to GitHub Actions.", { organizationId, repository: ask.kind === "push" ? ask.repository : null });
    return { skipped: "actions" } satisfies DriveResult;
  }
  const opened = yield* (yield* OrganizationRuntime).open(organizationId);
  if (opened.status !== "connected") {
    // The next follow reads the tags again, so a follow doesn't retry; a push or a plan does.
    if (drive.kind === "follow") return { skipped: "unreachable" } satisfies DriveResult;
    return yield* new Unavailable({ message: "Your servers didn't answer. Ployz tries again.", userFacing: true });
  }
  const report = yield* opened.connected.drive(drive).pipe(
    Effect.catchIf((error) => rpcErrorCode(error) === "invalid_argument", (error) =>
      Effect.fail(new Validation({ message: `This drive can't run: ${error.message}`, userFacing: true }))),
  );
  // The run's log is the only place Cloud says how a drive ended.
  yield* Effect.logInfo("Drive ended.", { organizationId, kind: drive.kind, deploys: report.deploys.map(endedOf) });
  return { report } satisfies DriveResult;
}, Effect.scoped);

/** A push to a branch, as GitHub sends it. Tags and deleted branches deploy nothing. */
export type BranchPush = {
  readonly deliveryId: string;
  readonly installationId: number;
  readonly repositoryId: number;
  readonly repository: string;
  readonly branch: string;
  readonly commit: string;
};

/** Ask each Organization linked to the push's installation to drive it, keyed by the delivery. */
export const drivePush = Effect.fn("Driver.drivePush")(function* (push: BranchPush) {
  const organizations = yield* listLinkedOrganizationIds(push.installationId);
  // One send for every Organization, so a failure leaves none of them asked and GitHub's redelivery asks them all.
  if (organizations.length > 0) {
    yield* sendInngestEvent(organizations.map((organizationId) => driveRequested.create({
      organizationId,
      key: `push:${push.deliveryId}`,
      // Pushes to one branch run one at a time, in the order they came, so an older commit never lands last.
      lane: `${organizationId}:push:${push.repositoryId}:${push.branch}`,
      ask: {
        kind: "push",
        installationId: push.installationId,
        repositoryId: push.repositoryId,
        repository: push.repository,
        branch: push.branch,
        commit: push.commit,
      },
    })));
  }
  return organizations.length;
});

/** Every Organization with a paired Server: the tag follow's fan-out. */
export const listFollowedOrganizationIds = Effect.fn("Driver.listFollowedOrganizationIds")(function* () {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.selectDistinct({ id: organizationMachine.organizationId }).from(organizationMachine);
  return rows.map((row) => row.id);
});

/** The most a hand-off carries: past it, a client deploys the plan itself. */
const MAX_HAND_OFF_BYTES = 256 * 1024;

export const HandOffInput = Schema.Struct({
  organizationId: Schema.String,
  /** The client's own key for this hand-off, so sending it again starts nothing new. */
  key: Schema.String.check(Schema.isMinLength(16), Schema.isMaxLength(64)),
  namespace: Schema.String,
  specs: Schema.Array(Schema.Unknown),
  versions: Schema.Array(Schema.Unknown),
});

/** Hand Cloud a plan a person signed, to run after the client that signed it is gone. */
export const handOffSignedPlan = Effect.fn("Driver.handOff")(function* (caller: Caller, input: typeof HandOffInput.Type) {
  yield* requireAccessById(caller, input.organizationId, "changes:deploy");
  if (new TextEncoder().encode(JSON.stringify(input)).length > MAX_HAND_OFF_BYTES) {
    return yield* new Validation({ message: "This plan is too large to hand to Ployz Cloud. Deploy it from this computer.", userFacing: true });
  }
  yield* sendInngestEvent(driveRequested.create({
    organizationId: input.organizationId,
    key: `signed:${input.key}`,
    lane: `${input.organizationId}:signed:${input.key}`,
    ask: { kind: "signed", namespace: input.namespace, specs: input.specs, versions: input.versions },
  }));
  return { handedOff: true } as const;
});
