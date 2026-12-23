import "@tanstack/react-start/server-only";
import { Context, Data, Effect, Layer, Result, Schema } from "effect";
import type { GithubAccess, GithubDisconnected } from "#/modules/github/github-access";
import type { GithubRepository } from "#/modules/github/github";
import {
  githubBranchNameSchema,
  githubChangedPathsSchema,
  githubCheckSuiteConclusionSchema,
  githubCheckSuiteStatusSchema,
  githubCompareStatusSchema,
  githubExactShaSchema,
  githubIdSchema,
  githubNonEmptyStringSchema,
  githubRepositoryFullNameSchema,
  githubResolvedRepositorySchema,
  encodeGithubPath,
  githubRepositoryPathSchema,
  githubSafeBranchRefSchema,
  githubTimestampSchema,
  isValidGithubBranchRef,
  isValidGithubExactSha,
  isValidGithubId,
  type GithubResolvedRepository,
} from "#/modules/github/github-ingestion.contracts";
import type { GithubReadPermission, GithubReadScope } from "#/modules/github/github-authority.server";
import { GithubTokens } from "#/modules/github/github-token.server";
import { AppConfig } from "#/server/config.server";

export const GITHUB_API_VERSION = "2022-11-28";

type GithubRequestHeaders = { "X-GitHub-Api-Version": string; Accept?: string; Authorization?: string };
export type GithubObservationOperation =
  | "resolve_repository"
  | "resolve_branch_head"
  | "compare_commits"
  | "fetch_check_suite"
  | "list_repositories"
  | "list_branches"
  | "resolve_file_ref"
  | "list_files"
  | "fetch_contents"
  | "list_commits"
  | "resolve_commit"
  | "installation_token"
  | "download_source"
  | "fetch_installation"
  | "fetch_pull_request"
  | "list_check_runs"
  | "create_check_run"
  | "update_check_run"
  | "list_comments"
  | "create_comment"
  | "update_comment"
  | "delete_comment"
  | "exchange_user_code"
  | "list_user_installations"
  | "read_user_membership"
  | "read_collaborator_permission";

export type GithubObservationErrorCode =
  | "invalid_argument"
  | "request_failed"
  | "not_found"
  | "invalid_response"
  | "identity_mismatch"
  | "refused"
  | "read_limit";

export class GithubObservationError extends Data.TaggedError(
  "GithubObservationError",
)<{
  code: GithubObservationErrorCode;
  operation: GithubObservationOperation;
  status?: number;
  retryAfterSeconds?: number;
  retriable: boolean;
  message: string;
}> {}

/**
 * The minter gives out no more repositories' code until `retryAfterSeconds` from now. A person reads its message as it
 * is, and a job waits that long.
 */
export class GithubReadLimited extends GithubObservationError {
  readonly publicErrorCategory = "rate-limited" as const;
  readonly userFacing = true;
  override readonly retryAfterSeconds: number;
  constructor(retryAfterSeconds: number) {
    const minutes = Math.ceil(retryAfterSeconds / 60);
    super({
      code: "read_limit", operation: "installation_token", status: 429, retriable: true,
      message: `Ployz Cloud has read too many repositories this hour. Try again in ${minutes} ${minutes === 1 ? "minute" : "minutes"}.`,
    });
    this.retryAfterSeconds = retryAfterSeconds;
  }
}

export const isGithubReadLimited = (cause: unknown): cause is GithubReadLimited => cause instanceof GithubReadLimited;

function githubObservationError(args: {
  code: GithubObservationErrorCode;
  operation: GithubObservationOperation;
  status?: number;
  retryAfterSeconds?: number;
  retriable: boolean;
}): GithubObservationError {
  return new GithubObservationError({
    ...args,
    message: `GitHub ${args.operation} failed (${args.code}).`,
  });
}

export function isGithubObservationNotFound(
  cause: unknown,
): cause is GithubObservationError {
  return cause instanceof GithubObservationError && cause.code === "not_found";
}

/**
 * A missing permission is a 403 GitHub won't lift by waiting, or a token mint GitHub refused with 422 for naming a
 * permission the installation never accepted. Rate limits are retriable 403s.
 */
export function githubLacksPermission(cause: unknown): cause is GithubObservationError {
  return cause instanceof GithubObservationError
    && ((cause.status === 403 && !cause.retriable) || (cause.operation === "installation_token" && cause.status === 422));
}

function resolvedRepositoryPath(
  repository: GithubResolvedRepository,
): string | null {
  if (
    Result.isFailure(
      Schema.decodeUnknownResult(githubResolvedRepositorySchema)(repository, {
        onExcessProperty: "error",
      }),
    )
  ) {
    return null;
  }
  const [owner, name] = repository.fullName.split("/");
  if (!owner || !name) return null;
  return `${encodeURIComponent(owner)}/${encodeURIComponent(name)}`;
}

const repositoryResponseSchema = Schema.Struct({
  id: githubIdSchema,
  full_name: githubRepositoryFullNameSchema,
});
const branchRefResponseSchema = Schema.Struct({
  ref: githubSafeBranchRefSchema,
  object: Schema.Struct({
    type: Schema.Literal("commit"),
    sha: githubExactShaSchema,
  }),
});
const compareResponseSchema = Schema.Struct({
  status: githubCompareStatusSchema,
  base_commit: Schema.optionalKey(
    Schema.Struct({ sha: githubExactShaSchema }),
  ),
  files: Schema.Array(
    Schema.Struct({
      filename: Schema.String,
      previous_filename: Schema.optionalKey(Schema.String),
    }),
  ),
});
const checkSuiteResponseSchema = Schema.Struct({
  id: githubIdSchema,
  head_sha: githubExactShaSchema,
  status: githubCheckSuiteStatusSchema,
  conclusion: Schema.NullOr(githubCheckSuiteConclusionSchema),
  updated_at: githubTimestampSchema,
});
const pullRequestResponseSchema = Schema.Struct({
  number: githubIdSchema,
  state: Schema.Literals(["open", "closed"]),
  title: Schema.String,
  user: Schema.NullOr(Schema.Struct({ id: githubIdSchema, login: Schema.String.check(Schema.isMinLength(1)), type: Schema.String })),
  head: Schema.Struct({
    ref: githubBranchNameSchema, sha: githubExactShaSchema, repo: Schema.NullOr(Schema.Struct({ id: githubIdSchema })),
  }),
  base: Schema.Struct({ ref: githubBranchNameSchema }),
  merged: Schema.Boolean,
  merge_commit_sha: Schema.NullOr(githubExactShaSchema),
  commits: Schema.Number,
  updated_at: Schema.optional(Schema.String),
});
const installationRepositoriesSchema = Schema.Struct({
  repositories: Schema.Array(Schema.Struct({
    id: githubIdSchema,
    name: githubNonEmptyStringSchema,
    full_name: githubNonEmptyStringSchema,
    private: Schema.Boolean,
    default_branch: githubNonEmptyStringSchema,
    html_url: githubNonEmptyStringSchema,
    updated_at: Schema.DateFromString,
  })),
  total_count: Schema.Finite.check(Schema.isInt(), Schema.isGreaterThanOrEqualTo(0), Schema.isLessThanOrEqualTo(Number.MAX_SAFE_INTEGER)),
});
export type GithubInstallationRepositoriesResponse = typeof installationRepositoriesSchema.Type;
export const GITHUB_REPOSITORIES_PAGE_SIZE = 100;

/** What each repository read needs of GitHub, and all its token gets. */
const READ_PERMISSIONS = {
  resolve_repository: "metadata",
  read_collaborator_permission: "metadata",
  fetch_check_suite: "checks",
  fetch_pull_request: "pull_requests",
  resolve_branch_head: "contents",
  compare_commits: "contents",
  list_branches: "contents",
  list_commits: "contents",
  resolve_commit: "contents",
  resolve_file_ref: "contents",
  list_files: "contents",
  fetch_contents: "contents",
  download_source: "contents",
} as const satisfies Partial<Record<GithubObservationOperation, GithubReadPermission>>;

/**
 * A read of one repository, which its token covers alone; a public read needs no token, so it may know only a name.
 * Every write goes through `GithubAuthority`.
 */
export type GithubJsonRequest<S extends Schema.ConstraintDecoder<unknown>> = {
  path: `/${string}`;
  operation: keyof typeof READ_PERMISSIONS;
  schema: S;
} & (
  | { access: GithubAccess; repositoryId: number }
  | { access: Extract<GithubAccess, { type: "public" }>; repositoryId?: undefined }
);

export type GithubReadError = GithubObservationError | GithubDisconnected;

export interface GithubApiService {
  readonly archive: (input: { access: GithubAccess; repository: GithubResolvedRepository; sha: string }) => Effect.Effect<Response, GithubReadError>;
  readonly json: <S extends Schema.ConstraintDecoder<unknown>>(
    input: GithubJsonRequest<S>,
  ) => Effect.Effect<S["Type"], GithubReadError>;
  /** The installation `access` reads through, once Cloud checked it may: linked to the Organization and not suspended. */
  readonly installationOf: (access: GithubAccess) => Effect.Effect<number, GithubReadError>;
  /** One page of what an installation grants, read as Cloud for the repository cache. Never repository contents. */
  readonly installationRepositories: (
    input: { installationId: number; page: number },
  ) => Effect.Effect<GithubInstallationRepositoriesResponse, GithubObservationError>;
}

export class GithubApi extends Context.Service<GithubApi, GithubApiService>()(
  "ployz/GithubApi",
) {}

function retryAfterSeconds(response: Response): number | undefined {
  const value = response.headers.get("retry-after");
  if (!value || !/^\d+$/.test(value)) return undefined;
  const seconds = Number(value);
  return Number.isSafeInteger(seconds) ? seconds : undefined;
}

function isRetriableGithubResponse(response: Response): boolean {
  if (response.status === 429 || response.status >= 500) return true;
  if (response.status !== 403) return false;
  return (
    response.headers.get("x-ratelimit-remaining") === "0" ||
    retryAfterSeconds(response) !== undefined
  );
}

/** What a GitHub response that failed means: not found, or failed, retriable when waiting can lift it. */
export function githubResponseError(response: Response, operation: GithubObservationOperation): GithubObservationError {
  return githubObservationError({
    code: response.status === 404 ? "not_found" : "request_failed",
    operation,
    status: response.status,
    retryAfterSeconds: retryAfterSeconds(response),
    retriable: isRetriableGithubResponse(response),
  });
}

export const resolveGithubRepository = Effect.fn(
  "Github.resolveGithubRepository",
)(function* (access: GithubAccess, repositoryId: number) {
  const operation = "resolve_repository";
  if (!isValidGithubId(repositoryId)) {
    return yield* githubObservationError({
      code: "invalid_argument",
      operation,
      retriable: false,
    });
  }

  const api = yield* GithubApi;
  const observed = yield* api.json({
    access,
    repositoryId,
    path: `/repositories/${repositoryId}`,
    operation,
    schema: repositoryResponseSchema,
  });
  if (observed.id !== repositoryId) {
    return yield* githubObservationError({
      code: "identity_mismatch",
      operation,
      retriable: false,
    });
  }
  return {
    id: repositoryId,
    fullName: observed.full_name,
  };
});

export const resolveGithubBranchHead = Effect.fn(
  "Github.resolveGithubBranchHead",
)(function* (
  access: GithubAccess,
  repository: GithubResolvedRepository,
  ref: string,
) {
  const operation = "resolve_branch_head";
  const repositoryPath = resolvedRepositoryPath(repository);
  if (!repositoryPath || !isValidGithubBranchRef(ref)) {
    return yield* githubObservationError({
      code: "invalid_argument",
      operation,
      retriable: false,
    });
  }

  const gitRef = ref.slice("refs/".length);
  const api = yield* GithubApi;
  const observed = yield* api
    .json({
      access,
      repositoryId: repository.id,
      path: `/repos/${repositoryPath}/git/ref/${encodeURIComponent(gitRef)}`,
      operation,
      schema: branchRefResponseSchema,
    })
    .pipe(
      Effect.map((value) => ({ state: "present" as const, value })),
      Effect.catchIf(isGithubObservationNotFound, () =>
        Effect.succeed({ state: "absent" as const }),
      ),
    );
  if (observed.state === "absent") {
    return { state: "absent" as const, ref };
  }
  if (observed.value.ref !== ref) {
    return yield* githubObservationError({
      code: "invalid_response",
      operation,
      retriable: false,
    });
  }

  return {
    state: "present" as const,
    ref,
    headSha: observed.value.object.sha,
  };
});

export const compareInstallationRepositoryCommits = Effect.fn(
  "Github.compareInstallationRepositoryCommits",
)(function* (
  access: GithubAccess,
  repository: GithubResolvedRepository,
  baseSha: string,
  headSha: string,
) {
  const operation = "compare_commits";
  const repositoryPath = resolvedRepositoryPath(repository);
  if (
    !repositoryPath ||
    !isValidGithubExactSha(baseSha) ||
    !isValidGithubExactSha(headSha)
  ) {
    return yield* githubObservationError({
      code: "invalid_argument",
      operation,
      retriable: false,
    });
  }

  const api = yield* GithubApi;
  const testimony = yield* api.json({
    access,
    repositoryId: repository.id,
    path: `/repos/${repositoryPath}/compare/${baseSha}...${headSha}`,
    operation,
    schema: compareResponseSchema,
  });
  if (testimony.base_commit && testimony.base_commit.sha !== baseSha) {
    return yield* githubObservationError({
      code: "invalid_response",
      operation,
      retriable: false,
    });
  }

  const paths = testimony.files.flatMap((file) =>
    file.previous_filename
      ? [file.filename, file.previous_filename]
      : [file.filename],
  );
  const canonicalPaths = yield* Schema.decodeUnknownEffect(
    githubChangedPathsSchema,
  )(paths).pipe(
    Effect.mapError(() =>
      githubObservationError({
        code: "invalid_response",
        operation,
        retriable: false,
      }),
    ),
  );

  return {
    status: testimony.status,
    baseSha,
    headSha,
    changedPaths: canonicalPaths,
    pathsComplete: testimony.files.length < 300,
  };
});

const commitSchema = Schema.Struct({
  sha: githubExactShaSchema,
  commit: Schema.Struct({
    message: Schema.String,
    committer: Schema.NullOr(Schema.Struct({ date: Schema.optional(Schema.String) })),
  }),
});
const commitCountSchema = Schema.Finite.check(Schema.isInt(), Schema.isGreaterThanOrEqualTo(0));
const behindResponseSchema = Schema.Struct({
  status: githubCompareStatusSchema,
  ahead_by: commitCountSchema,
  behind_by: commitCountSchema,
  base_commit: commitSchema,
  commits: Schema.Array(commitSchema),
});

export type GithubCommitLine = { sha: string; title: string; at: string | null };

const commitLine = (commit: typeof commitSchema.Type): GithubCommitLine => ({
  sha: commit.sha,
  title: commit.commit.message.split("\n", 1)[0] ?? "",
  at: commit.commit.committer?.date ?? null,
});

/**
 * How `headSha` stands against `baseSha`: GitHub's compare status, how many commits it leads by, and both commits'
 * lines. The head's line is unknown when it leads by more commits than one response lists.
 */
export const compareGithubCommitsBehind = Effect.fn("Github.compareCommitsBehind")(function* (
  access: GithubAccess,
  repository: GithubResolvedRepository,
  baseSha: string,
  headSha: string,
) {
  const operation = "compare_commits";
  const repositoryPath = resolvedRepositoryPath(repository);
  if (!repositoryPath || !isValidGithubExactSha(baseSha) || !isValidGithubExactSha(headSha)) {
    return yield* githubObservationError({ code: "invalid_argument", operation, retriable: false });
  }
  const api = yield* GithubApi;
  const compared = yield* api.json({
    access,
    repositoryId: repository.id,
    path: `/repos/${repositoryPath}/compare/${baseSha}...${headSha}`,
    operation,
    schema: behindResponseSchema,
  });
  if (compared.base_commit.sha !== baseSha) {
    return yield* githubObservationError({ code: "invalid_response", operation, retriable: false });
  }
  const last = compared.commits.at(-1);
  // Behind, the head is an ancestor the response doesn't list.
  const head = compared.status === "identical" ? compared.base_commit : last?.sha === headSha ? last : undefined;
  return {
    status: compared.status,
    aheadBy: compared.ahead_by,
    behindBy: compared.behind_by,
    base: commitLine(compared.base_commit),
    head: head === undefined ? null : commitLine(head),
  };
});

export const fetchInstallationCheckSuite = Effect.fn(
  "Github.fetchInstallationCheckSuite",
)(function* (
  access: GithubAccess,
  repository: GithubResolvedRepository,
  checkSuiteId: number,
) {
  const operation = "fetch_check_suite";
  const repositoryPath = resolvedRepositoryPath(repository);
  if (!repositoryPath || !isValidGithubId(checkSuiteId)) {
    return yield* githubObservationError({
      code: "invalid_argument",
      operation,
      retriable: false,
    });
  }

  const api = yield* GithubApi;
  const testimony = yield* api.json({
    access,
    repositoryId: repository.id,
    path: `/repos/${repositoryPath}/check-suites/${checkSuiteId}`,
    operation,
    schema: checkSuiteResponseSchema,
  });
  if (testimony.id !== checkSuiteId) {
    return yield* githubObservationError({
      code: "identity_mismatch",
      operation,
      retriable: false,
    });
  }
  return {
    checkSuiteId,
    headSha: testimony.head_sha,
    status: testimony.status,
    conclusion: testimony.conclusion,
    updatedAt: testimony.updated_at,
  };
});

/** A pull request as GitHub has it now, so a late or repeated delivery never acts on an older state. */
export const fetchInstallationPullRequest = Effect.fn(
  "Github.fetchInstallationPullRequest",
)(function* (access: GithubAccess, repositoryId: number, number: number) {
  const operation = "fetch_pull_request";
  if (!isValidGithubId(repositoryId) || !isValidGithubId(number)) {
    return yield* githubObservationError({ code: "invalid_argument", operation, retriable: false });
  }
  const api = yield* GithubApi;
  const observed = yield* api.json({
    access,
    repositoryId,
    path: `/repositories/${repositoryId}/pulls/${number}`,
    operation,
    schema: pullRequestResponseSchema,
  });
  if (observed.number !== number) {
    return yield* githubObservationError({ code: "identity_mismatch", operation, retriable: false });
  }
  return {
    open: observed.state === "open",
    title: observed.title,
    // A deleted author shows as GitHub's "ghost" user.
    author: { id: observed.user?.id ?? null, login: observed.user?.login ?? "ghost", isBot: observed.user?.type === "Bot" },
    headRepositoryId: observed.head.repo?.id ?? null,
    headBranch: observed.head.ref,
    headSha: observed.head.sha,
    targetBranch: observed.base.ref,
    commits: observed.commits,
    // Only a merged pull request's is its merge commit.
    mergeCommitSha: observed.merged ? observed.merge_commit_sha : null,
    // GitHub always sends it; the Config Store orders pull request facts by it.
    updatedAt: observed.updated_at ?? null,
  };
});

type GithubBranch = { name: string };
type GithubInstallationReposPage = {
  repositories: GithubRepository[];
  page: number;
  totalCount: number;
  hasNextPage: boolean;
};

const GithubBranchesResponse = Schema.Array(
  Schema.Struct({ name: githubNonEmptyStringSchema }),
);
const RepositoryFullName = Schema.String.check(
  Schema.isPattern(/^[^/\s]+\/[^/\s]+$/),
);

export const listInstallationReposPage = Effect.fn(
  "Github.listInstallationReposPage",
)(function* (installationId: number, page: number) {
  const api = yield* GithubApi;
  const response = yield* api.installationRepositories({ installationId, page });
  return {
    repositories: response.repositories.map((repository) => ({
      id: repository.id,
      name: repository.name,
      full_name: repository.full_name,
      private: repository.private,
      default_branch: repository.default_branch,
      html_url: repository.html_url,
      repo_updated_at: repository.updated_at.toISOString(),
    })),
    page,
    totalCount: response.total_count,
    hasNextPage:
      page * GITHUB_REPOSITORIES_PAGE_SIZE < response.total_count,
  } satisfies GithubInstallationReposPage;
});

export const listGithubRepositoryBranches = Effect.fn(
  "Github.listGithubRepositoryBranches",
)(function* (access: GithubAccess, repository: GithubResolvedRepository) {
  const fullName = yield* Schema.decodeUnknownEffect(RepositoryFullName)(
    repository.fullName,
  ).pipe(
    Effect.mapError(
      () =>
        new GithubObservationError({
          code: "invalid_argument",
          operation: "list_branches",
          retriable: false,
          message: "GitHub list branches failed.",
        }),
    ),
  );
  const api = yield* GithubApi;
  const branches: GithubBranch[] = [];
  let page = 1;
  while (true) {
    const pageBranches = yield* api.json({
      access,
      repositoryId: repository.id,
      path: `/repos/${fullName}/branches?per_page=100&page=${page}`,
      operation: "list_branches",
      schema: GithubBranchesResponse,
    });
    branches.push(...pageBranches);
    if (pageBranches.length < 100) break;
    page += 1;
  }
  return branches.sort((left, right) => left.name.localeCompare(right.name));
});

export const listGithubRepositoryFiles = Effect.fn("Github.listGithubRepositoryFiles")(
  function* (access: GithubAccess, repository: GithubResolvedRepository, ref: string) {
    const api = yield* GithubApi;
    const repositoryPath = encodeGithubPath(repository.fullName);
    const base: `/${string}` = `/repos/${repositoryPath}`;
    const commit = yield* api.json({
      access,
      repositoryId: repository.id,
      path: `${base}/commits/${encodeURIComponent(ref)}`,
      operation: "resolve_file_ref",
      schema: Schema.Struct({
        commit: Schema.Struct({ tree: Schema.Struct({ sha: githubExactShaSchema }) }),
      }),
    });
    const tree = yield* api.json({
      access,
      repositoryId: repository.id,
      path: `${base}/git/trees/${commit.commit.tree.sha}?recursive=1`,
      operation: "list_files",
      schema: Schema.Struct({
        truncated: Schema.Boolean,
        tree: Schema.Array(Schema.Struct({
          path: githubRepositoryPathSchema,
          type: Schema.Literals(["blob", "tree", "commit"]),
          mode: Schema.String,
        })),
      }),
    });
    // GitHub bounds recursive trees to 100,000 entries / 7 MB; report partial results.
    return {
      paths: tree.tree.filter((entry) => entry.type === "blob" && entry.mode !== "120000")
        .map((entry) => entry.path),
      truncated: tree.truncated,
    };
  },
);

/** What GitHub's contents API holds at `path`: a directory's entries, or one file, its base64 `content` absent past 1 MB. */
export const readGithubRepositoryContents = Effect.fn("Github.readGithubRepositoryContents")(
  function* (access: GithubAccess, repository: GithubResolvedRepository, path: string, ref: string) {
    const api = yield* GithubApi;
    const repositoryPath = encodeGithubPath(repository.fullName);
    const filePath = encodeGithubPath(path);
    return yield* api.json({
      access,
      repositoryId: repository.id,
      path: `/repos/${repositoryPath}/contents/${filePath}?ref=${encodeURIComponent(ref)}`,
      operation: "fetch_contents",
      schema: Schema.Union([
        Schema.Array(Schema.Struct({ path: Schema.String })),
        Schema.Struct({
          type: Schema.String,
          size: Schema.Number,
          encoding: Schema.optional(Schema.String),
          content: Schema.optional(Schema.String),
        }),
      ]),
    });
  },
);

const commitResponseSchema = Schema.Struct({
  sha: githubExactShaSchema,
  commit: Schema.Struct({
    message: Schema.String,
    author: Schema.NullOr(Schema.Struct({ name: Schema.String })),
    committer: Schema.NullOr(Schema.Struct({ date: githubTimestampSchema })),
  }),
  author: Schema.NullOr(Schema.Struct({ login: Schema.String })),
});

export type GithubCommit = { readonly sha: string; readonly message: string; readonly author: string | null; readonly committed_at: string | null };

const commitOf = (observed: typeof commitResponseSchema.Type): GithubCommit => ({
  sha: observed.sha,
  message: observed.commit.message.split("\n", 1)[0] ?? "",
  author: observed.author?.login ?? observed.commit.author?.name ?? null,
  committed_at: observed.commit.committer?.date ?? null,
});

export const PICKER_COMMITS = 20;

export const listGithubBranchCommits = Effect.fn("Github.listGithubBranchCommits")(
  function* (access: GithubAccess, repository: GithubResolvedRepository, branch: string, limit: number) {
    const api = yield* GithubApi;
    const observed = yield* api.json({
      access,
      repositoryId: repository.id,
      path: `/repos/${encodeGithubPath(repository.fullName)}/commits?sha=${encodeURIComponent(branch)}&per_page=${limit}`,
      operation: "list_commits",
      schema: Schema.Array(commitResponseSchema),
    });
    return observed.map(commitOf);
  },
);

export const resolveGithubCommit = Effect.fn("Github.resolveGithubCommit")(
  function* (access: GithubAccess, repository: GithubResolvedRepository, prefix: string) {
    const operation = "resolve_commit";
    if (!/^[0-9a-f]{4,40}$/iu.test(prefix)) {
      return yield* githubObservationError({ code: "not_found", operation, retriable: false });
    }
    const api = yield* GithubApi;
    const observed = yield* api.json({
      access,
      repositoryId: repository.id,
      path: `/repos/${encodeGithubPath(repository.fullName)}/commits/${prefix.toLowerCase()}`,
      operation,
      schema: commitResponseSchema,
    }).pipe(Effect.catchIf(
      // GitHub answers 422 for a prefix that names no commit, or several.
      (cause) => cause instanceof GithubObservationError && cause.status === 422,
      () => githubObservationError({ code: "not_found", operation, retriable: false }),
    ));
    if (!observed.sha.startsWith(prefix.toLowerCase())) {
      return yield* githubObservationError({ code: "invalid_response", operation, retriable: false });
    }
    return commitOf(observed);
  },
);

export const GithubApiLive = Layer.effect(
  GithubApi,
  Effect.gen(function* () {
    const config = yield* AppConfig;
    const tokens = yield* GithubTokens;

    const bearer = (access: Exclude<GithubAccess, { type: "public" }>, scope: GithubReadScope) => access.type === "installation"
      ? tokens.systemInstallationToken(access.installationId, scope)
      : tokens.installationToken(access.organizationId, access.installationId, scope);

    const request = Effect.fn("GithubApi.request")(
      function* <S extends Schema.ConstraintDecoder<unknown>>(input: {
        token: string | null;
        path: `/${string}`;
        operation: GithubObservationOperation;
        schema: S;
      }) {
        const headers: GithubRequestHeaders = { Accept: "application/vnd.github+json", "X-GitHub-Api-Version": GITHUB_API_VERSION };
        if (input.token !== null) headers.Authorization = `Bearer ${input.token}`;
        const response = yield* Effect.tryPromise({
          try: (signal) => fetch(`${config.github.origins.api}${input.path}`, { signal, headers }),
          catch: () =>
            githubObservationError({
              code: "request_failed",
              operation: input.operation,
              retriable: true,
            }),
        });
        if (!response.ok) return yield* githubResponseError(response, input.operation);
        const parsedJson = yield* Effect.tryPromise({
          try: async () => {
            const text = await response.text();
            const body: unknown = text === "" ? {} : JSON.parse(text);
            return body;
          },
          catch: () =>
            githubObservationError({
              code: "invalid_response",
              operation: input.operation,
              status: response.status,
              retriable: false,
            }),
        });
        return yield* Schema.decodeUnknownEffect(input.schema)(parsedJson).pipe(
          Effect.mapError(() =>
            githubObservationError({
              code: "invalid_response",
              operation: input.operation,
              status: response.status,
              retriable: false,
            }),
          ),
        );
      },
    );

    const json: GithubApiService["json"] = Effect.fn("GithubApi.json")(
      function* <S extends Schema.ConstraintDecoder<unknown>>({ access, repositoryId, ...input }: GithubJsonRequest<S>) {
        if (access.type === "public") return yield* request({ ...input, token: null });
        if (!isValidGithubId(access.installationId) || !isValidGithubId(repositoryId)) {
          return yield* githubObservationError({ code: "invalid_argument", operation: input.operation, retriable: false });
        }
        const token = yield* bearer(access, { repositoryId, permission: READ_PERMISSIONS[input.operation] });
        return yield* request({ ...input, token });
      },
    );

    const installationOf: GithubApiService["installationOf"] = (access) => access.type === "public"
      ? Effect.fail(githubObservationError({ code: "invalid_argument", operation: "installation_token", retriable: false }))
      : tokens.usable(access);

    const installationRepositories: GithubApiService["installationRepositories"] = Effect.fn("GithubApi.installationRepositories")(
      function* (input) {
        if (!isValidGithubId(input.installationId) || !Number.isSafeInteger(input.page) || input.page < 1) {
          return yield* githubObservationError({ code: "invalid_argument", operation: "list_repositories", retriable: false });
        }
        const token = yield* tokens.systemInstallationToken(input.installationId, { repositoryId: null, permission: "metadata" });
        return yield* request({
          token,
          path: `/installation/repositories?per_page=${GITHUB_REPOSITORIES_PAGE_SIZE}&page=${input.page}`,
          operation: "list_repositories",
          schema: installationRepositoriesSchema,
        });
      },
    );

    const archive: GithubApiService["archive"] = Effect.fn("GithubApi.archive")(function* (input) {
      const repository = resolvedRepositoryPath(input.repository);
      if (!repository || !isValidGithubExactSha(input.sha)) {
        return yield* githubObservationError({ code: "invalid_argument", operation: "download_source", retriable: false });
      }
      const token = input.access.type === "public"
        ? null
        : yield* bearer(input.access, { repositoryId: input.repository.id, permission: READ_PERMISSIONS.download_source });
      const headers: GithubRequestHeaders = { "X-GitHub-Api-Version": GITHUB_API_VERSION };
      if (token !== null) headers.Authorization = `Bearer ${token}`;
      return yield* Effect.tryPromise({
        try: async (signal) => {
          // Never forward installation credentials across the archive redirect.
          const redirect = await fetch(`${config.github.origins.api}/repos/${repository}/tarball/${input.sha}`, {
            signal, redirect: "manual", headers,
          });
          const location = redirect.headers.get("location");
          await redirect.body?.cancel();
          if (redirect.status !== 302 || !location) throw new Error("Archive redirect missing");
          const url = new URL(location);
          if (url.origin !== config.github.origins.codeload || url.username || url.password) throw new Error("Invalid archive destination");
          const response = await fetch(url, { signal, redirect: "error" });
          if (!response.ok || !response.body) { await response.body?.cancel(); throw new Error("Archive download failed"); }
          return response;
        },
        catch: () => githubObservationError({ code: "request_failed", operation: "download_source", retriable: false }),
      });
    });
    return { json, installationOf, installationRepositories, archive };
  }),
);
