import "@tanstack/react-start/server-only";

import { Effect, Schema } from "effect";
import { GITHUB_BUILD_WORKFLOW_FILE, GITHUB_BUILD_WORKFLOW_PATH } from "#/modules/github/github-build-workflow";
import { GithubAuthority } from "#/modules/github/github-authority.server";
import { githubIdSchema, githubRepositoryFullNameSchema } from "#/modules/github/github-ingestion.contracts";
import type { GithubAccess } from "#/modules/github/github-access";
import { GithubApi, GithubObservationError } from "#/modules/github/github-observation.api";

const repositoryIdSchema = Schema.Struct({ id: githubIdSchema, full_name: githubRepositoryFullNameSchema });

/** The installation's repository, as the authority names it, for an `access` Cloud may act through now. */
const repositoryOf = Effect.fn("Github.repositoryOf")(function* (access: GithubAccess, repositoryId: number) {
  return { installationId: yield* (yield* GithubApi).installationOf(access), repositoryId };
});

/**
 * The ID of the repository a dispatched run records by name. A rename redirects; the minter then checks the run is
 * this repository's.
 */
const repositoryNamed = Effect.fn("Github.repositoryNamed")(function* (access: GithubAccess, fullName: string) {
  const api = yield* GithubApi;
  const [owner = "", name = ""] = fullName.split("/");
  const found = yield* api.json({
    access, path: `/repos/${encodeURIComponent(owner)}/${encodeURIComponent(name)}`, operation: "resolve_repository", schema: repositoryIdSchema,
  });
  return yield* repositoryOf(access, found.id);
});

/**
 * Dispatch the build workflow on `branch` and learn its run. Inputs are visible on GitHub, so they
 * never carry secrets: the runner fetches those at check-in. Whoever holds the App's authority
 * fills `cloud`, and refuses a branch whose workflow file is not one Ployz offers.
 */
export const dispatchGithubBuildWorkflow = Effect.fn("Github.dispatchBuildWorkflow")(function* (input: {
  access: GithubAccess; repositoryId: number; branch: string; inputs: { build: string; runner: string };
}) {
  const repository = yield* repositoryOf(input.access, input.repositoryId);
  return yield* (yield* GithubAuthority).dispatchBuild({ ...repository, branch: input.branch, inputs: input.inputs });
});

/**
 * Dispatch the rule's build workflow on `branch` to build `commit`, the commit a person's Deploy under the rule pinned.
 * Its only input from Cloud is `commit`: a rule's file declares no `build`.
 */
export const dispatchApprovedGithubBuild = Effect.fn("Github.dispatchApprovedBuild")(function* (input: {
  access: GithubAccess; repositoryId: number; branch: string; workflow: string; commit: string;
}) {
  if (input.workflow !== GITHUB_BUILD_WORKFLOW_PATH) {
    return yield* new GithubObservationError({
      code: "invalid_argument", operation: "dispatch_workflow", retriable: false, message: `Ployz dispatches only .github/workflows/${GITHUB_BUILD_WORKFLOW_FILE}.`,
    });
  }
  const repository = yield* repositoryOf(input.access, input.repositoryId);
  return yield* (yield* GithubAuthority).dispatchApprovedBuild({ ...repository, branch: input.branch, commit: input.commit });
});

export type GithubRunRef = { access: GithubAccess; fullName: string; runId: number };

export const cancelGithubRun = Effect.fn("Github.cancelRun")(function* (input: GithubRunRef) {
  const repository = yield* repositoryNamed(input.access, input.fullName);
  yield* (yield* GithubAuthority).cancelBuild({ ...repository, runId: input.runId });
});
