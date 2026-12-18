import { Effect } from "effect";
import { describe, expect, it } from "vitest";
import { organizationAccess } from "./github-access";
import { cancelGithubRun } from "./github-build.server";
import { GithubAuthority, type GithubAuthorityService } from "./github-authority.server";
import { GithubApi, GithubObservationError, githubLacksPermission } from "./github-observation.api";
import { fakeGithubApi, fakeGithubAuthority } from "#/test/fake-github";

/** Run `effect` with `acme/api` (42) in installation 7, the authority answering as `answers` says. */
function withGithub<A, E>(effect: Effect.Effect<A, E, GithubApi | GithubAuthority>, answers: Partial<GithubAuthorityService>) {
  const authority = fakeGithubAuthority(answers);
  const api = fakeGithubApi({ "/repos/acme/api": { id: 42, full_name: "acme/api" } });
  return Effect.runPromise(effect.pipe(
    Effect.provideService(GithubApi, api.service),
    Effect.provideService(GithubAuthority, authority.service),
  )).then((value) => ({ value, calls: authority.calls }));
}

const access = organizationAccess("org", 7);

describe("a build run Cloud acts on", () => {
  it("is cancelled in the repository its recorded name resolves to", async () => {
    const cancel = await withGithub(cancelGithubRun({ access, fullName: "acme/api", runId: 3 }), { cancelBuild: () => Effect.void });
    expect(cancel.calls).toEqual([{ operation: "cancelBuild", input: { installationId: 7, repositoryId: 42, runId: 3 } }]);
  });
});

describe("an installation that never accepted a permission an operation needs", () => {
  it("lacks it when GitHub refuses the operation's token with 422, so the PR check is skipped", () => {
    const refused = new GithubObservationError({ code: "request_failed", operation: "installation_token", status: 422, retriable: false, message: "not granted" });
    expect(githubLacksPermission(refused)).toBe(true);
    expect(githubLacksPermission(new GithubObservationError({ ...refused, operation: "create_check_run" }))).toBe(false);
  });
});
