import "@tanstack/react-start/server-only";
import type { Drive, DriveReport } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { organizationAccess } from "#/modules/github/github-access";
import { GithubAuthority } from "#/modules/github/github-authority.server";
import { GITHUB_BUILD_WORKFLOW_PATH } from "#/modules/github/github-build-workflow";
import { readGithubRepositoryContents } from "#/modules/github/github-observation.api";
import { listLinkedOrganizationIds } from "#/modules/github/github.repository";
import type { Caller } from "#/modules/identity/actor";
import { sendInngestEvent } from "#/modules/inngest/client";
import { organizationMachine } from "#/modules/machines/tables";
import { requireAccessById } from "#/modules/organization/access.server";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { Database } from "#/server/database.server";
import { Unavailable, Validation } from "#/server/public-error";
import { type DriveAsk, driveRequested } from "./driver.events";

/** What Cloud keeps of a run: nothing. The report lives in the run's own history and goes with it. */
export type DriveResult = { readonly skipped: "actions" } | { readonly report: DriveReport };

/**
 * The Drive a push becomes, or null when GitHub Actions builds it: a repository whose commit holds Ployz's workflow
 * runs it on every push and deploys straight to its Servers. Otherwise a rule Server builds the commit, reading it with
 * a token for that one repository's contents.
 */
const pushDrive = Effect.fn("Driver.pushDrive")(function* (organizationId: string, ask: Extract<DriveAsk, { kind: "push" }>) {
  const access = organizationAccess(organizationId, ask.installationId);
  const actions = yield* readGithubRepositoryContents(access, ask.repository, GITHUB_BUILD_WORKFLOW_PATH, ask.commit).pipe(
    Effect.as(true),
    Effect.catchIf((error) => error._tag === "GithubObservationError" && error.code === "not_found", () => Effect.succeed(false)),
  );
  if (actions) return null;
  const reader = yield* (yield* GithubAuthority).readToken(ask.installationId, {
    repositoryIds: [ask.repositoryId],
    permissions: { contents: "read" },
  });
  return { kind: "push", repository_id: ask.repositoryId, branch: ask.branch, commit: ask.commit, reader } satisfies Drive;
});

function signedDrive(ask: Extract<DriveAsk, { kind: "signed" }>): Drive {
  // SAFETY: the SDK decodes each spec and version again and refuses the drive when one isn't.
  return { kind: "signed", namespace: ask.namespace, specs: ask.specs, versions: ask.versions } as Drive;
}

/** How one Deploy of a drive ended, for its run's log: specs and versions stay out of it. */
function endedOf(run: DriveReport["runs"][number]) {
  const where = { namespace: run.namespace, rule: run.rule ?? null };
  switch (run.ended.status) {
    case "unchanged": return { ...where, status: run.ended.status };
    case "refused": return { ...where, status: run.ended.status, message: run.ended.message };
    case "deployed": return {
      ...where, status: run.ended.status, outcome: run.ended.outcome.type, partial: run.ended.partial, unreached: run.ended.unreached,
    };
  }
}

/** Run one drive in `organizationId` to its end. Its Servers check every change it carries against what a person signed. */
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
    return yield* new Unavailable({ message: "Your servers didn't answer. Ployz tries again.", userFacing: true });
  }
  const report = yield* opened.connected.drive(drive);
  // The run's log is the only place Cloud says how a drive ended.
  yield* Effect.logInfo("Drive ended.", { organizationId, kind: drive.kind, runs: report.runs.map(endedOf) });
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
  for (const organizationId of organizations) {
    yield* sendInngestEvent(driveRequested.create({
      organizationId,
      key: `push:${push.deliveryId}`,
      ask: {
        kind: "push",
        installationId: push.installationId,
        repositoryId: push.repositoryId,
        repository: push.repository,
        branch: push.branch,
        commit: push.commit,
      },
    }));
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

/**
 * Hand Cloud a plan a person signed, to run after the client that signed it is gone. Cloud adds nothing to it: every
 * Server checks each spec against the versions, so a plan no one signed changes nothing that reaches data.
 */
export const handOffSignedPlan = Effect.fn("Driver.handOff")(function* (caller: Caller, input: typeof HandOffInput.Type) {
  yield* requireAccessById(caller, input.organizationId, "changes:deploy");
  if (new TextEncoder().encode(JSON.stringify(input)).length > MAX_HAND_OFF_BYTES) {
    return yield* new Validation({ message: "This plan is too large to hand to Ployz Cloud. Deploy it from this computer.", userFacing: true });
  }
  yield* sendInngestEvent(driveRequested.create({
    organizationId: input.organizationId,
    key: `signed:${input.key}`,
    ask: { kind: "signed", namespace: input.namespace, specs: input.specs, versions: input.versions },
  }));
  return { handedOff: true } as const;
});
