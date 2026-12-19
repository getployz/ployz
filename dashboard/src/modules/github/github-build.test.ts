import { describe, expect, it } from "vitest";
import { GithubObservationError, githubLacksPermission } from "./github-observation.api";

describe("an installation that never accepted a permission an operation needs", () => {
  it("lacks it when GitHub refuses the operation's token with 422, so the PR check is skipped", () => {
    const refused = new GithubObservationError({ code: "request_failed", operation: "installation_token", status: 422, retriable: false, message: "not granted" });
    expect(githubLacksPermission(refused)).toBe(true);
    expect(githubLacksPermission(new GithubObservationError({ ...refused, operation: "create_check_run" }))).toBe(false);
  });
});
