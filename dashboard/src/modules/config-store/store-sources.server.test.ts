import type { GitSource } from "@ployz/sdk";
import { Effect } from "effect";
import { describe, expect, it } from "vitest";
import { githubReaders } from "./store-sources.server";
import { GithubAuthority, type GithubReadScope } from "#/modules/github/github-authority.server";
import { GithubObservationError, type GithubObservationErrorCode } from "#/modules/github/github-observation.api";
import { fakeGithubAuthority } from "#/test/fake-github";

const source = (service: string, repository: string, repositoryId: number, installationId: number | null): GitSource => ({
  service,
  repository,
  repository_id: repositoryId,
  access: installationId === null ? { type: "public" } : { type: "github-installation", installationId },
  branch: "main",
  root_dir: "/",
  dockerfile_path: null,
  commit: null,
  builders: [],
  preferred_machine: null,
  status: null,
  message: null,
});

const kin = [
  source("kin-server", "cashdash-pro/Kin-Server", 981029426, 147113399),
  source("kin-queue", "cashdash-pro/Kin-Server", 981029426, 147113399),
  source("kin-table-solver", "nick-potts/kin-table-solver", 988278686, 173950934),
  source("docs", "acme/docs", 5, null),
];

function readers(sources: ReadonlyArray<GitSource>, refuse?: { installationId: number; code: GithubObservationErrorCode; status: number }) {
  const scopes: Array<{ installationId: number; scope: GithubReadScope | undefined }> = [];
  const authority = fakeGithubAuthority({
    readToken: (installationId, scope) => {
      scopes.push({ installationId, scope });
      return refuse?.installationId === installationId
        ? Effect.fail(new GithubObservationError({ code: refuse.code, operation: "installation_token", status: refuse.status, retriable: false, message: "refused" }))
        : Effect.succeed(`token-${installationId}`);
    },
  });
  return Effect.runPromise(githubReaders(sources).pipe(
    Effect.provideService(GithubAuthority, authority.service),
    Effect.result,
  )).then((result) => ({ result, scopes }));
}

describe("githubReaders", () => {
  it("gives each Service a token from the installation its repository is in", async () => {
    const { result, scopes } = await readers(kin);
    expect(result).toMatchObject({
      _tag: "Success",
      success: { "kin-server": "token-147113399", "kin-queue": "token-147113399", "kin-table-solver": "token-173950934" },
    });
    expect(scopes).toEqual(expect.arrayContaining([
      { installationId: 147113399, scope: { repositoryIds: [981029426], permissions: { contents: "read", pull_requests: "read" } } },
      { installationId: 173950934, scope: { repositoryIds: [988278686], permissions: { contents: "read", pull_requests: "read" } } },
    ]));
    expect(scopes).toHaveLength(2);
  });

  it("names the account and repository when the App can't read it", async () => {
    for (const status of [404, 422]) {
      const { result } = await readers(kin, { installationId: 173950934, code: status === 404 ? "not_found" : "request_failed", status });
      expect(result).toMatchObject({
        _tag: "Failure",
        failure: {
          _tag: "SourceUnreadable",
          message: "The GitHub App on nick-potts can't read nick-potts/kin-table-solver. Grant access under Organization → GitHub.",
        },
      });
    }
  });

  it("asks for a retry when GitHub doesn't answer", async () => {
    const { result } = await readers(kin, { installationId: 147113399, code: "request_failed", status: 502 });
    expect(result).toMatchObject({
      _tag: "Failure",
      failure: { _tag: "SourceUnreadable", message: "GitHub didn't answer while reading the source. Deploy again." },
    });
  });
});
