import "@tanstack/react-start/server-only";
import crypto from "node:crypto";
import { AwsClient } from "aws4fetch";
import { Cache, Context, Duration, Effect, Exit, Layer, Redacted, Schema } from "effect";
import {
  GITHUB_BUILD_WORKFLOW_FILE, GITHUB_BUILD_WORKFLOW_PATH, GITHUB_WORKFLOW_TEMPLATES, type GithubWorkflowTemplate,
} from "#/modules/github/github-build-workflow";
import type { GithubAccess } from "#/modules/github/github-access";
import { encodeGithubPath, githubIdSchema, githubNonEmptyStringSchema, githubTimestampSchema, isValidGithubExactSha, isValidGithubId } from "#/modules/github/github-ingestion.contracts";
import {
  GITHUB_API_VERSION, GithubApi, GithubObservationError, githubResponseError, type GithubObservationOperation,
} from "#/modules/github/github-observation.api";
import { AppConfig, type GithubMinterAuth } from "#/server/config.server";

/**
 * Everything Cloud does in GitHub with the App's own authority: the App JWT, installation tokens, the build workflow's
 * runs, the Ployz check, the App's one comment on a pull request and the connect code. Nothing else in Cloud reads the App's key or client secret, mints a
 * token, or calls an Actions path, so one layer decides who holds that authority. The local layer holds it in Cloud,
 * as a Self-hosted Cloud does. The minter layer asks the minter, which holds the key outside Cloud and grants Cloud
 * only read tokens and the narrow operations below.
 */

export type GithubReadPermission = "contents" | "metadata" | "pull_requests" | "checks";
export type GithubReadPermissions = Partial<Record<GithubReadPermission, "read">>;

/** The most a token Cloud holds may read. A token request names a subset, or gets all of it. */
export const GITHUB_READ_SET = { contents: "read", metadata: "read", pull_requests: "read", checks: "read" } as const satisfies GithubReadPermissions;

/** SHA-256 of a workflow file after CRLF becomes LF, as hex, the way the minter compares a file with Ployz's. */
export function githubBuildWorkflowDigest(bytes: Uint8Array): string {
  const text = Buffer.from(bytes).toString("latin1").replaceAll("\r\n", "\n");
  return crypto.createHash("sha256").update(Buffer.from(text, "latin1")).digest("hex");
}

/** Each workflow Ployz offers, by digest. Its keys are what `minter/src/canonical-workflows.json` must list. */
export function githubWorkflowTemplates(): ReadonlyMap<string, GithubWorkflowTemplate> {
  return new Map(Object.entries(GITHUB_WORKFLOW_TEMPLATES).map(([template, workflow]) =>
    // SAFETY: the keys of `GITHUB_WORKFLOW_TEMPLATES` are its templates.
    [githubBuildWorkflowDigest(Buffer.from(workflow, "utf8")), template as GithubWorkflowTemplate]));
}

/** What each operation's own token may do, for that one repository. */
const OWN_PERMISSIONS = {
  workflow: { contents: "read", actions: "read" },
  runs: { actions: "read" },
  dispatch: { contents: "read", actions: "write" },
  act: { actions: "write" },
  check: { checks: "write" },
  comment: { pull_requests: "write" },
} as const satisfies Record<string, Readonly<Record<string, "read" | "write">>>;
type OwnNeed = keyof typeof OWN_PERMISSIONS;

/** An installation token lives an hour; an operation's own token is kept for less, so none expires mid-call. */
const OWN_TOKEN_TTL = Duration.minutes(50);

/** GitHub refuses the whole mint when it names a permission the installation never accepted. */
const unaccepted = (error: GithubObservationError) => error.operation === "installation_token" && error.status === 422;

/**
 * A read token with `scope`'s permissions, or the whole read set. An installation that never accepted, say, Checks
 * still reads its code: on GitHub's refusal, the token asks only for what the installation accepted.
 */
function readSetToken(
  installationId: number,
  scope: GithubReadScope | undefined,
  installation: GithubAuthorityService["installation"],
  mintWith: (permissions: GithubReadPermissions) => Effect.Effect<string, GithubObservationError>,
): Effect.Effect<string, GithubObservationError> {
  if (scope?.permissions !== undefined) return mintWith(scope.permissions);
  return mintWith(GITHUB_READ_SET).pipe(Effect.catchIf(unaccepted, () => installation(installationId).pipe(
    Effect.flatMap(({ permissions }) => mintWith(Object.fromEntries(Object.keys(GITHUB_READ_SET)
      .filter((name) => permissions[name] === "read" || permissions[name] === "write")
      .map((name) => [name, "read"])))),
  )));
}

export type GithubRepositoryRef = { readonly installationId: number; readonly repositoryId: number };
export type GithubBuildRunRef = GithubRepositoryRef & { readonly runId: number };

/** Which repositories and read permissions a read token covers. Left out, every repository and the whole read set. */
export type GithubReadScope = { readonly repositoryIds?: ReadonlyArray<number>; readonly permissions?: GithubReadPermissions };

/** A build workflow run's metadata. Never its jobs, logs or artifacts. */
export type GithubBuildRun = {
  readonly id: number;
  readonly url: string;
  readonly headSha: string;
  readonly event: string;
  readonly status: string | null;
  readonly conclusion: string | null;
  readonly attempt?: number;
};

/**
 * The build workflow on the repository's default branch: `state` is null when GitHub lists no such workflow.
 * `template` names the file Ployz offers that it is, byte for byte up to line endings, or null. `dispatchable` says whoever
 * holds the authority dispatches it: the minter only a canonical file, and Cloud holding the key any file.
 */
export type GithubBuildWorkflowFile = {
  readonly fullName: string;
  readonly defaultBranch: string;
  readonly state: string | null;
  readonly template: GithubWorkflowTemplate | null;
  readonly dispatchable: boolean;
};

export type GithubBuildDispatch = GithubRepositoryRef & {
  readonly branch: string;
  /** `cloud` is not one: whoever holds the authority fills it with this Cloud's origin. */
  readonly inputs: { readonly build: string; readonly runner?: string; readonly commit?: string };
};

export type GithubDispatchedBuild = { readonly runId: number; readonly runUrl: string; readonly headSha: string; readonly workflowRef: string };

/** A commit a person approved or reviewed under a rule, built by the rule's workflow on the rule's branch. */
export type GithubApprovedDispatch = GithubRepositoryRef & { readonly branch: string; readonly commit: string };

/** The Ployz check on a commit, completed. Two checks of one name on one commit stay apart by `externalId`. */
export type GithubCheck = GithubRepositoryRef & {
  readonly headSha: string;
  readonly name: string;
  readonly externalId: string;
  readonly conclusion: "success" | "neutral";
  readonly detailsUrl: string;
  readonly title: string;
  readonly summary: string;
};

/**
 * The first line of the App's one comment on a pull request. Whoever holds the authority writes it, so the comment is
 * found again and no other is touched. `minter/src/policy.ts` keeps a copy.
 */
export const PREVIEW_COMMENT_MARKER = "<!-- ployz-preview -->";

/** The App's one comment on a pull request: `line` after the marker, or deleted when `line` is null. */
export type GithubComment = GithubRepositoryRef & { readonly number: number; readonly line: string | null };

/** Who authorized the App, and the installations they reach. Their user token never leaves the authority. */
export type GithubConnectedUser = {
  readonly login: string;
  readonly installations: ReadonlyArray<{
    readonly id: number;
    readonly account: { readonly login: string; readonly type: string; readonly avatarUrl: string | null };
    readonly suspendedAt: string | null;
    /**
     * Owns the account: its admin for an Organization, the person for a User. Reaching it is not owning it. Null when
     * GitHub wouldn't say, such as an Organization whose SSO the person hasn't signed in to.
     */
    readonly administers: boolean | null;
  }>;
};

type Failure = GithubObservationError;

export interface GithubAuthorityService {
  /** A token that reads `permissions` (the whole read set by default), on `repositoryIds` or every repository. */
  readonly readToken: (
    installationId: number,
    scope?: GithubReadScope,
  ) => Effect.Effect<string, Failure>;
  readonly installation: (installationId: number) => Effect.Effect<{ url: string; permissions: Readonly<Record<string, string>> }, Failure>;
  readonly buildWorkflow: (input: GithubRepositoryRef) => Effect.Effect<GithubBuildWorkflowFile, Failure>;
  readonly buildRuns: (input: GithubRepositoryRef & { readonly headSha: string; readonly event: "push" }) => Effect.Effect<ReadonlyArray<GithubBuildRun>, Failure>;
  readonly buildRun: (input: GithubBuildRunRef) => Effect.Effect<GithubBuildRun, Failure>;
  /** Refused unless the branch head's `ployz-build.yml` is one Ployz offers. */
  readonly dispatchBuild: (input: GithubBuildDispatch) => Effect.Effect<GithubDispatchedBuild, Failure>;
  /**
   * Dispatch the rule's `ployz-build.yml` on its branch with `commit` as input; the grant Machine checks the commit
   * against what the person signed. Cloud holding the key dispatches any file there, as a hand-written rule file names
   * its own Cloud. The minter dispatches only the rule template, and fills `cloud` itself.
   */
  readonly dispatchApprovedBuild: (input: GithubApprovedDispatch) => Effect.Effect<{ readonly runId: number; readonly runUrl: string }, Failure>;
  /** A run that already finished can't be cancelled; that's fine. */
  readonly cancelBuild: (input: GithubBuildRunRef) => Effect.Effect<void, Failure>;
  /** Run a completed build run again, as the push that started it. The minter has no such route: it is refused there. */
  readonly rerunBuild: (input: GithubBuildRunRef) => Effect.Effect<void, Failure>;
  readonly postCheck: (input: GithubCheck) => Effect.Effect<{ checkRunId: number }, Failure>;
  /** Refused, as `githubLacksPermission` reads it, by an installation that hasn't accepted Pull requests: write. */
  readonly postComment: (input: GithubComment) => Effect.Effect<{ commentId: number | null }, Failure>;
  readonly connect: (code: string) => Effect.Effect<GithubConnectedUser, Failure>;
}

export class GithubAuthority extends Context.Service<GithubAuthority, GithubAuthorityService>()("ployz/GithubAuthority") {}

/** The permissions an installation of the GitHub App has granted, and where its owner manages them. */
export const fetchAppInstallationPermissions = Effect.fn(
  "Github.fetchAppInstallationPermissions",
)(function* (installationId: number) {
  return yield* (yield* GithubAuthority).installation(installationId);
});

/**
 * The installation's completed check run `name` on a commit for `externalId`: updated in place when the commit already
 * has that one, else created. Two checks of one name on one commit (two pull requests from one head) stay apart by
 * `externalId`. The caller serializes posts per check, so two never race to create.
 */
export const postInstallationCheckRun = Effect.fn(
  "Github.postInstallationCheckRun",
)(function* (access: GithubAccess, repositoryId: number, input: {
  headSha: string; name: string; externalId: string; conclusion: "success" | "neutral"; detailsUrl: string; title: string; summary: string;
}) {
  if (!isValidGithubId(repositoryId) || !isValidGithubExactSha(input.headSha)) {
    return yield* failure({ code: "invalid_argument", operation: "create_check_run", retriable: false });
  }
  const installationId = yield* (yield* GithubApi).installationOf(access);
  return yield* (yield* GithubAuthority).postCheck({ installationId, repositoryId, ...input });
});

/** The App's one comment on a pull request: `line` after the marker, written in place, or deleted when `line` is null. */
export const postInstallationComment = Effect.fn(
  "Github.postInstallationComment",
)(function* (access: GithubAccess, repositoryId: number, input: { number: number; line: string | null }) {
  if (!isValidGithubId(repositoryId) || !isValidGithubId(input.number)) {
    return yield* failure({ code: "invalid_argument", operation: "create_comment", retriable: false });
  }
  const installationId = yield* (yield* GithubApi).installationOf(access);
  return yield* (yield* GithubAuthority).postComment({ installationId, repositoryId, ...input });
});

const failure = (args: {
  code: GithubObservationError["code"]; operation: GithubObservationOperation; status?: number; retryAfterSeconds?: number; retriable: boolean; reason?: string;
}) => {
  const { reason, ...fields } = args;
  return new GithubObservationError({
    ...fields,
    message: reason === undefined ? `GitHub ${args.operation} failed (${args.code}).` : `GitHub ${args.operation} was refused: ${reason}`,
  });
};

const refused = (operation: GithubObservationOperation, reason: string) => failure({ code: "refused", operation, retriable: false, reason });

const invalidResponse = (operation: GithubObservationOperation) => failure({ code: "invalid_response", operation, retriable: false });

/** A JSON answer as `schema` reads it; anything else is an invalid response. */
const decodeAs = <S extends Schema.ConstraintDecoder<unknown>>(schema: S, text: string, operation: GithubObservationOperation) =>
  Effect.try({ try: () => JSON.parse(text), catch: () => invalidResponse(operation) }).pipe(
    Effect.flatMap((value) => Schema.decodeUnknownEffect(schema)(value).pipe(Effect.mapError(() => invalidResponse(operation)))),
  );

export function createGithubAppJwt(input: { readonly appId: string; readonly privateKey: string }): string {
  const privateKey = input.privateKey.replace(/\\n/g, "\n");
  const now = Math.floor(Date.now() / 1000);
  const header = Buffer.from(JSON.stringify({ alg: "RS256", typ: "JWT" })).toString("base64url");
  const payload = Buffer.from(JSON.stringify({ iss: input.appId, iat: now - 60, exp: now + 600 })).toString("base64url");
  const signature = crypto
    .createSign("RSA-SHA256")
    .update(`${header}.${payload}`)
    .sign({ key: privateKey, padding: crypto.constants.RSA_PKCS1_PADDING }, "base64url");
  return `${header}.${payload}.${signature}`;
}

const tokenSchema = Schema.Struct({
  token: githubNonEmptyStringSchema,
  expires_at: githubTimestampSchema,
  permissions: Schema.optional(Schema.Record(Schema.String, Schema.String)),
});
const installationSchema = Schema.Struct({ html_url: Schema.String, permissions: Schema.Record(Schema.String, Schema.String) });
const repositorySchema = Schema.Struct({ full_name: Schema.String, default_branch: Schema.String });
const workflowSchema = Schema.Struct({ path: Schema.String, state: Schema.String });
const branchSchema = Schema.Struct({ object: Schema.Struct({ type: Schema.String, sha: Schema.String }) });
const runSchema = Schema.Struct({
  id: githubIdSchema,
  html_url: Schema.String,
  head_sha: Schema.String,
  event: Schema.String,
  path: Schema.String,
  status: Schema.NullOr(Schema.String),
  conclusion: Schema.NullOr(Schema.String),
  run_attempt: Schema.optional(Schema.Number),
});
const runsSchema = Schema.Struct({ workflow_runs: Schema.Array(runSchema) });
const dispatchedSchema = Schema.Struct({ workflow_run_id: githubIdSchema, html_url: Schema.String });
const checkRunsSchema = Schema.Struct({
  check_runs: Schema.Array(Schema.Struct({
    id: githubIdSchema,
    external_id: Schema.optional(Schema.NullOr(Schema.String)),
    app: Schema.optional(Schema.NullOr(Schema.Struct({ id: Schema.Number }))),
  })),
});
const checkRunSchema = Schema.Struct({ id: githubIdSchema });
const commentsSchema = Schema.Array(Schema.Struct({
  id: githubIdSchema,
  body: Schema.optional(Schema.NullOr(Schema.String)),
  performed_via_github_app: Schema.optional(Schema.NullOr(Schema.Struct({ id: Schema.Number }))),
}));
const commentSchema = Schema.Struct({ id: githubIdSchema });
const userAccessTokenSchema = Schema.Struct({ access_token: githubNonEmptyStringSchema });
const userSchema = Schema.Struct({ login: githubNonEmptyStringSchema });
const userInstallationsSchema = Schema.Struct({
  installations: Schema.Array(Schema.Struct({
    id: githubIdSchema,
    account: Schema.Struct({ login: githubNonEmptyStringSchema, type: Schema.String, avatar_url: Schema.NullOr(Schema.String) }),
    suspended_at: Schema.NullOr(Schema.String),
  })),
});
const membershipSchema = Schema.Struct({ state: Schema.String, role: Schema.String });

const CHECK_PAGES = 10;
const COMMENT_PAGES = 10;
const INSTALLATION_PAGES = 10;

const runOf = (run: typeof runSchema.Type): GithubBuildRun =>
  ({ id: run.id, url: run.html_url, headSha: run.head_sha, event: run.event, status: run.status, conclusion: run.conclusion, attempt: run.run_attempt });

/**
 * How long one call to GitHub or the minter may take, its body included; past this, Cloud reads it as down. A start
 * that stalls after GitHub took its dispatch ends inside its step, as a call that failed.
 */
const ANSWER_TIMEOUT = "30 seconds";
const withinAnswerTime = (operation: GithubObservationOperation) => <A, E, R>(call: Effect.Effect<A, E, R>) =>
  call.pipe(Effect.timeoutOrElse({ duration: ANSWER_TIMEOUT, orElse: () => Effect.fail(failure({ code: "request_failed", operation, retriable: true })) }));
/** A request and the read of its answer within the bound. A call cut off there aborts its request, body included, so its connection closes. */
const abortedPastAnswerTime = <A, E, R>(operation: GithubObservationOperation, call: (abort: AbortSignal) => Effect.Effect<A, E, R>) =>
  Effect.suspend(() => {
    const abort = new AbortController();
    return call(abort.signal).pipe(Effect.onInterrupt(() => Effect.sync(() => abort.abort())));
  }).pipe(withinAnswerTime(operation));

/** The App's authority held in this Cloud, from `GITHUB_APP_PRIVATE_KEY` and `GITHUB_APP_CLIENT_SECRET`. */
export const makeGithubAuthorityLocal = Effect.fn("GithubAuthority.makeLocal")(function* (secrets: {
  readonly appPrivateKey: Redacted.Redacted<string>; readonly appClientSecret: Redacted.Redacted<string>;
}) {
  const config = yield* AppConfig;
  const { origins, appId, appClientId } = config.github;
  const cloud = config.app.url.origin;
  const templates = githubWorkflowTemplates();

  /** GitHub's answer when it succeeded. */
  const respond = Effect.fn("GithubAuthority.respond")(function* (input: {
    operation: GithubObservationOperation; token: string | null; path: `/${string}`; method?: "POST" | "PATCH" | "DELETE"; body?: unknown; origin?: string; accept?: string;
    abort?: AbortSignal;
  }) {
    const headers = new Headers({ Accept: input.accept ?? "application/vnd.github+json", "X-GitHub-Api-Version": GITHUB_API_VERSION });
    if (input.token !== null) headers.set("Authorization", `Bearer ${input.token}`);
    const init: RequestInit = { headers };
    if (input.method === "DELETE") init.method = input.method;
    else if (input.method !== undefined) {
      headers.set("Content-Type", "application/json");
      init.method = input.method;
      init.body = JSON.stringify(input.body ?? {});
    }
    const response = yield* Effect.tryPromise({
      try: (signal) => fetch(`${input.origin ?? origins.api}${input.path}`, { ...init, signal: input.abort ? AbortSignal.any([signal, input.abort]) : signal }),
      catch: () => failure({ code: "request_failed", operation: input.operation, retriable: true }),
    });
    if (!response.ok) {
      yield* Effect.promise(async () => response.body?.cancel());
      return yield* githubResponseError(response, input.operation);
    }
    return response;
  });

  const send = (input: Parameters<typeof respond>[0]) => abortedPastAnswerTime(input.operation, (abort) => respond({ ...input, abort }).pipe(
    Effect.flatMap((response) => Effect.tryPromise({ try: () => response.text(), catch: () => invalidResponse(input.operation) })),
  ));

  /** A file's bytes on the default branch, or null when it holds no such file. Bytes, not text, so the digest is the minter's. */
  const defaultBranchFile = (token: string, repositoryId: number, path: string) =>
    abortedPastAnswerTime("fetch_contents", (abort) => respond({
      operation: "fetch_contents", token, path: `/repositories/${repositoryId}/contents/${path}`, accept: "application/vnd.github.raw", abort,
    }).pipe(
      Effect.flatMap((response) => Effect.tryPromise({
        try: async () => new Uint8Array(await response.arrayBuffer()),
        catch: () => failure({ code: "request_failed", operation: "fetch_contents", retriable: true }),
      })),
    )).pipe(
      Effect.catchIf((error) => error.code === "not_found", () => Effect.succeed(null)),
    );

  const call = <S extends Schema.ConstraintDecoder<unknown>>(schema: S, input: Parameters<typeof send>[0]) =>
    send(input).pipe(Effect.flatMap((text) => decodeAs(schema, text, input.operation)));

  const appJwt = Effect.try({
    try: () => createGithubAppJwt({ appId, privateKey: Redacted.value(secrets.appPrivateKey) }),
    catch: () => failure({ code: "request_failed", operation: "installation_token", retriable: false }),
  });

  /**
   * GitHub answers a token mint under a secondary limit with a bare 403, and can cut its body short: both pass, so
   * the mint is tried again rather than failed.
   */
  const mint = (installationId: number, body: {
    permissions: Readonly<Record<string, "read" | "write">>; repository_ids?: ReadonlyArray<number>;
  }) => abortedPastAnswerTime("installation_token", (abort) => Effect.gen(function* () {
    const operation = "installation_token";
    const jwt = yield* appJwt;
    const response = yield* Effect.tryPromise({
      try: (signal) => fetch(`${origins.api}/app/installations/${installationId}/access_tokens`, {
        signal: AbortSignal.any([signal, abort]),
        method: "POST",
        headers: { Authorization: `Bearer ${jwt}`, Accept: "application/vnd.github+json", "X-GitHub-Api-Version": GITHUB_API_VERSION, "Content-Type": "application/json" },
        body: JSON.stringify(body),
      }),
      catch: () => failure({ code: "request_failed", operation, retriable: true }),
    });
    if (!response.ok) {
      yield* Effect.promise(async () => response.body?.cancel());
      const answered = githubResponseError(response, operation);
      return yield* failure({
        code: answered.code, operation, status: response.status, retryAfterSeconds: answered.retryAfterSeconds,
        retriable: response.status === 403 || response.status === 429 || response.status >= 500,
      });
    }
    const cutShort = () => failure({ code: "request_failed", operation, status: response.status, retriable: true });
    const text = yield* Effect.tryPromise({ try: () => response.text(), catch: cutShort });
    const parsed = yield* Effect.try({ try: () => JSON.parse(text), catch: cutShort });
    return yield* Schema.decodeUnknownEffect(tokenSchema)(parsed).pipe(Effect.mapError(() => invalidResponse(operation)));
  }).pipe(Effect.withSpan("GithubAuthority.mint")));

  /** A token for one repository with what the operation needs, kept until shortly before it expires. Cloud never hands it on. */
  const owned = yield* Cache.makeWith(
    (key: GithubRepositoryRef & { readonly need: OwnNeed }) =>
      mint(key.installationId, { permissions: OWN_PERMISSIONS[key.need], repository_ids: [key.repositoryId] }).pipe(Effect.map((minted) => minted.token)),
    { capacity: 1024, timeToLive: (exit) => Exit.isSuccess(exit) ? OWN_TOKEN_TTL : Duration.zero },
  );
  const own = (ref: GithubRepositoryRef, need: OwnNeed) =>
    Cache.get(owned, { installationId: ref.installationId, repositoryId: ref.repositoryId, need });

  const buildRunOf = Effect.fn("GithubAuthority.buildRunOf")(function* (token: string, input: GithubBuildRunRef, operation: GithubObservationOperation) {
    const run = yield* call(runSchema, { operation, token, path: `/repositories/${input.repositoryId}/actions/runs/${input.runId}` });
    if (run.path !== GITHUB_BUILD_WORKFLOW_PATH) return yield* refused(operation, "the run is not of the build workflow");
    return run;
  });

  const installation: GithubAuthorityService["installation"] = Effect.fn("GithubAuthority.local.installation")(function* (installationId) {
    const found = yield* call(installationSchema, { operation: "fetch_installation", token: yield* appJwt, path: `/app/installations/${installationId}` });
    return { url: found.html_url, permissions: found.permissions };
  });

  const readToken: GithubAuthorityService["readToken"] = (installationId, scope) => readSetToken(installationId, scope, installation, (permissions) =>
    Effect.gen(function* () {
      const minted = yield* mint(installationId, { permissions, repository_ids: scope?.repositoryIds });
      const beyond = Object.entries(minted.permissions ?? {}).some(([name, level]) => !Object.hasOwn(GITHUB_READ_SET, name) || level !== "read");
      if (beyond) return yield* failure({ code: "invalid_response", operation: "installation_token", retriable: false });
      return minted.token;
    }));

  const buildWorkflow: GithubAuthorityService["buildWorkflow"] = Effect.fn("GithubAuthority.local.buildWorkflow")(function* (input) {
    const token = yield* own(input, "workflow");
    // The contents API reads the default branch when given no ref, so the three reads need not wait on each other.
    const [repository, workflow, file] = yield* Effect.all([
      call(repositorySchema, { operation: "resolve_repository", token, path: `/repositories/${input.repositoryId}` }),
      call(workflowSchema, {
        operation: "fetch_workflow", token, path: `/repositories/${input.repositoryId}/actions/workflows/${GITHUB_BUILD_WORKFLOW_FILE}`,
      }).pipe(Effect.catchIf((error) => error.code === "not_found", () => Effect.succeed(null))),
      defaultBranchFile(token, input.repositoryId, GITHUB_BUILD_WORKFLOW_PATH),
    ], { concurrency: "unbounded" });
    return {
      fullName: repository.full_name,
      defaultBranch: repository.default_branch,
      state: workflow !== null && workflow.path === GITHUB_BUILD_WORKFLOW_PATH ? workflow.state : null,
      template: file === null ? null : templates.get(githubBuildWorkflowDigest(file)) ?? null,
      dispatchable: true,
    };
  });

  const buildRuns: GithubAuthorityService["buildRuns"] = Effect.fn("GithubAuthority.local.buildRuns")(function* (input) {
    const query = new URLSearchParams({ head_sha: input.headSha, event: input.event, per_page: "20" });
    const runs = yield* call(runsSchema, {
      operation: "list_push_runs",
      token: yield* own(input, "runs"),
      path: `/repositories/${input.repositoryId}/actions/workflows/${GITHUB_BUILD_WORKFLOW_FILE}/runs?${query.toString()}`,
    });
    return runs.workflow_runs.filter((run) => run.path === GITHUB_BUILD_WORKFLOW_PATH).map(runOf);
  });

  const buildRun: GithubAuthorityService["buildRun"] = Effect.fn("GithubAuthority.local.buildRun")(function* (input) {
    return runOf(yield* buildRunOf(yield* own(input, "runs"), input, "fetch_run"));
  });

  const dispatchBuild: GithubAuthorityService["dispatchBuild"] = Effect.fn("GithubAuthority.local.dispatchBuild")(function* (input) {
    const operation = "dispatch_workflow";
    const token = yield* own(input, "dispatch");
    const repository = yield* call(repositorySchema, { operation: "resolve_repository", token, path: `/repositories/${input.repositoryId}` });
    const branch = yield* call(branchSchema, {
      operation: "resolve_branch_head", token, path: `/repositories/${input.repositoryId}/git/ref/heads/${encodeGithubPath(input.branch)}`,
    }).pipe(Effect.catchIf((error) => error.code === "not_found", () => refused(operation, "branch not found")));
    if (branch.object.type !== "commit") return yield* refused(operation, "branch does not point at a commit");
    const head = branch.object.sha;
    const inputs = Object.fromEntries(Object.entries(input.inputs).filter((entry): entry is [string, string] => entry[1] !== undefined));
    const run = yield* call(dispatchedSchema, {
      operation, token, method: "POST", path: `/repositories/${input.repositoryId}/actions/workflows/${GITHUB_BUILD_WORKFLOW_FILE}/dispatches`,
      body: { ref: `refs/heads/${input.branch}`, inputs: { ...inputs, cloud }, return_run_details: true },
    });
    return { runId: run.workflow_run_id, runUrl: run.html_url, headSha: head, workflowRef: `${repository.full_name}/${GITHUB_BUILD_WORKFLOW_PATH}@refs/heads/${input.branch}` };
  });

  const dispatchApprovedBuild: GithubAuthorityService["dispatchApprovedBuild"] = Effect.fn("GithubAuthority.local.dispatchApprovedBuild")(function* (input) {
    const run = yield* call(dispatchedSchema, {
      operation: "dispatch_workflow",
      token: yield* own(input, "act"),
      method: "POST",
      path: `/repositories/${input.repositoryId}/actions/workflows/${GITHUB_BUILD_WORKFLOW_FILE}/dispatches`,
      body: { ref: `refs/heads/${input.branch}`, inputs: { commit: input.commit }, return_run_details: true },
    });
    return { runId: run.workflow_run_id, runUrl: run.html_url };
  });

  const cancelBuild: GithubAuthorityService["cancelBuild"] = Effect.fn("GithubAuthority.local.cancelBuild")(function* (input) {
    const token = yield* own(input, "act");
    yield* buildRunOf(token, input, "cancel_run");
    // A 409 says only that GitHub didn't cancel it now: the run counts as stopped once a read shows it completed. One
    // still queued or in progress fails the cancel, so Cloud keeps owing it.
    yield* send({ operation: "cancel_run", token, method: "POST", path: `/repositories/${input.repositoryId}/actions/runs/${input.runId}/cancel` }).pipe(
      Effect.catchIf((error) => error.status === 409, (error) => buildRunOf(token, input, "cancel_run").pipe(
        Effect.flatMap((run) => run.status === "completed" ? Effect.void : Effect.fail(error)),
      )),
    );
  });

  const rerunBuild: GithubAuthorityService["rerunBuild"] = Effect.fn("GithubAuthority.local.rerunBuild")(function* (input) {
    const token = yield* own(input, "act");
    yield* buildRunOf(token, input, "rerun_run");
    yield* send({ operation: "rerun_run", token, method: "POST", path: `/repositories/${input.repositoryId}/actions/runs/${input.runId}/rerun` });
  });

  const postCheck: GithubAuthorityService["postCheck"] = Effect.fn("GithubAuthority.local.postCheck")(function* (input) {
    const token = yield* own(input, "check");
    const repository = `/repositories/${input.repositoryId}` as const;
    let existing: number | undefined;
    for (let page = 1; existing === undefined && page <= CHECK_PAGES; page++) {
      const query = new URLSearchParams({ check_name: input.name, filter: "all", per_page: "100", page: String(page) });
      const { check_runs: runs } = yield* call(checkRunsSchema, {
        operation: "list_check_runs", token, path: `${repository}/commits/${input.headSha}/check-runs?${query.toString()}`,
      });
      existing = runs.find((run) => String(run.app?.id) === appId && (run.external_id ?? undefined) === input.externalId)?.id;
      if (runs.length < 100) break;
    }
    const body = {
      name: input.name, external_id: input.externalId, status: "completed", conclusion: input.conclusion, details_url: input.detailsUrl,
      output: { title: input.title, summary: input.summary },
    };
    const posted = existing === undefined
      ? yield* call(checkRunSchema, { operation: "create_check_run", token, method: "POST", path: `${repository}/check-runs`, body: { ...body, head_sha: input.headSha } })
      : yield* call(checkRunSchema, { operation: "update_check_run", token, method: "PATCH", path: `${repository}/check-runs/${existing}`, body });
    return { checkRunId: posted.id };
  });

  const postComment: GithubAuthorityService["postComment"] = Effect.fn("GithubAuthority.local.postComment")(function* (input) {
    const token = yield* own(input, "comment");
    const repository = `/repositories/${input.repositoryId}` as const;
    let existing: { id: number; body: string | null } | undefined;
    for (let page = 1; existing === undefined && page <= COMMENT_PAGES; page++) {
      const comments = yield* call(commentsSchema, {
        operation: "list_comments", token, path: `${repository}/issues/${input.number}/comments?per_page=100&page=${page}`,
      });
      const found = comments.find((comment) => String(comment.performed_via_github_app?.id) === appId && comment.body?.startsWith(`${PREVIEW_COMMENT_MARKER}\n`));
      if (found) existing = { id: found.id, body: found.body ?? null };
      if (comments.length < 100) break;
    }
    if (input.line === null) {
      if (existing) {
        yield* send({ operation: "delete_comment", token, method: "DELETE", path: `${repository}/issues/comments/${existing.id}` }).pipe(
          Effect.catchIf((error) => error.code === "not_found", () => Effect.void),
        );
      }
      return { commentId: null };
    }
    const body = `${PREVIEW_COMMENT_MARKER}\n${input.line}`;
    if (existing?.body === body) return { commentId: existing.id };
    const posted = existing === undefined
      ? yield* call(commentSchema, { operation: "create_comment", token, method: "POST", path: `${repository}/issues/${input.number}/comments`, body: { body } })
      : yield* call(commentSchema, { operation: "update_comment", token, method: "PATCH", path: `${repository}/issues/comments/${existing.id}`, body: { body } });
    return { commentId: posted.id };
  });

  const connect: GithubAuthorityService["connect"] = Effect.fn("GithubAuthority.local.connect")(function* (code) {
    const exchanged = yield* call(userAccessTokenSchema, {
      // The OAuth endpoint answers form-encoded unless asked for exactly this.
      operation: "exchange_user_code", token: null, origin: origins.web, method: "POST", path: "/login/oauth/access_token", accept: "application/json",
      body: { client_id: appClientId, client_secret: Redacted.value(secrets.appClientSecret), code },
    });
    const token = exchanged.access_token;
    const { login } = yield* call(userSchema, { operation: "list_user_installations", token, path: "/user" });
    const reached: Array<typeof userInstallationsSchema.Type["installations"][number]> = [];
    for (let page = 1; page <= INSTALLATION_PAGES; page++) {
      const listed = yield* call(userInstallationsSchema, { operation: "list_user_installations", token, path: `/user/installations?per_page=100&page=${page}` });
      reached.push(...listed.installations);
      if (listed.installations.length < 100) break;
    }
    const administers = (account: { login: string; type: string }) => account.type === "Organization"
      ? call(membershipSchema, { operation: "read_user_membership", token, path: `/user/memberships/orgs/${encodeURIComponent(account.login)}` }).pipe(
        Effect.map((membership): boolean | null => membership.state === "active" && membership.role === "admin"),
        Effect.catchIf((error) => error.code === "not_found", () => Effect.succeed(false)),
        Effect.orElseSucceed(() => null),
      )
      : Effect.succeed(account.type === "User" && account.login.toLowerCase() === login.toLowerCase());
    const installations = yield* Effect.forEach(reached, (found) => administers(found.account).pipe(Effect.map((owned) => ({
      id: found.id,
      account: { login: found.account.login, type: found.account.type, avatarUrl: found.account.avatar_url },
      suspendedAt: found.suspended_at,
      administers: owned,
    }))), { concurrency: 8 });
    return { login, installations };
  });

  return {
    readToken, installation, buildWorkflow, buildRuns, buildRun, dispatchBuild, dispatchApprovedBuild, cancelBuild, rerunBuild, postCheck, postComment,
    connect,
  } satisfies GithubAuthorityService;
});

const minterRefusalSchema = Schema.Struct({ error: Schema.Literal("refused"), reason: Schema.String });
const minterGithubSchema = Schema.Union([
  Schema.Struct({
    error: Schema.Literal("github"),
    operation: Schema.String,
    failure: Schema.Literal("status"),
    status: Schema.Number,
    retry_after: Schema.optional(Schema.Number),
  }),
  Schema.Struct({ error: Schema.Literal("github"), operation: Schema.String, failure: Schema.Literals(["unreachable", "unreadable", "overbroad"]) }),
]);
const minterTokenSchema = Schema.Struct({ token: githubNonEmptyStringSchema, expires_at: Schema.String });
const minterInstallationSchema = Schema.Struct({ url: Schema.String, permissions: Schema.Record(Schema.String, Schema.String) });
const minterWorkflowSchema = Schema.Struct({
  full_name: Schema.String, default_branch: Schema.String, state: Schema.NullOr(Schema.String), digest: Schema.NullOr(Schema.String), canonical: Schema.Boolean,
});
const minterListedRunSchema = Schema.Struct({
  id: githubIdSchema, url: Schema.String, head_sha: Schema.String, event: Schema.String, status: Schema.NullOr(Schema.String), attempt: Schema.Number,
});
const minterRunsSchema = Schema.Struct({ runs: Schema.Array(minterListedRunSchema) });
const minterRunSchema = Schema.Struct({ ...minterListedRunSchema.fields, conclusion: Schema.NullOr(Schema.String) });
const minterDispatchSchema = Schema.Struct({ run_id: githubIdSchema, run_url: Schema.String, head_sha: Schema.String, workflow_ref: Schema.String });
const minterCheckSchema = Schema.Struct({ check_run_id: githubIdSchema });
const minterCommentSchema = Schema.Struct({ comment_id: Schema.NullOr(githubIdSchema) });
const minterConnectSchema = Schema.Struct({
  login: githubNonEmptyStringSchema,
  installations: Schema.Array(Schema.Struct({
    id: githubIdSchema,
    account: Schema.Struct({ login: Schema.String, type: Schema.String, avatar_url: Schema.NullOr(Schema.String) }),
    suspended_at: Schema.NullOr(Schema.String),
    administers: Schema.NullOr(Schema.Boolean),
  })),
});

/** A minter route's JSON body: ids, names and inputs Cloud chose. JSON drops a field left undefined. */
type MinterBody = Readonly<Record<string, string | number | ReadonlyArray<number> | GithubReadPermissions | Readonly<Record<string, string | undefined>> | undefined>>;


/** The minter's answer when it refused or GitHub failed, as the error a direct GitHub call would have given. */
function minterError(operation: GithubObservationOperation, status: number, text: string): GithubObservationError {
  const refusal = Schema.decodeUnknownOption(Schema.fromJsonString(minterRefusalSchema))(text);
  if (status === 400 && refusal._tag === "Some") return refused(operation, refusal.value.reason.slice(0, 200));
  const github = Schema.decodeUnknownOption(Schema.fromJsonString(minterGithubSchema))(text);
  if (status === 502 && github._tag === "Some") {
    const answer = github.value;
    const minting = answer.operation === "installation_token";
    const failedOperation = minting ? "installation_token" : operation;
    switch (answer.failure) {
      case "unreachable":
        return failure({ code: "request_failed", operation: failedOperation, retriable: true });
      case "unreadable":
      case "overbroad":
        return failure({ code: "invalid_response", operation: failedOperation, retriable: false });
      case "status": {
        const { status: githubStatus, retry_after: retryAfter } = answer;
        // A token mint under a secondary limit answers a bare 403, so any 403 on a mint is worth trying again.
        const limited = githubStatus === 403 && (minting || retryAfter !== undefined);
        return failure({
          code: githubStatus === 404 ? "not_found" : "request_failed",
          operation: failedOperation,
          status: githubStatus,
          retryAfterSeconds: retryAfter,
          retriable: githubStatus === 429 || githubStatus >= 500 || limited,
        });
      }
    }
  }
  // The minter itself is down, throttled, or refuses Cloud's credential, which waiting won't fix.
  return failure({ code: "request_failed", operation, retriable: status === 429 || status >= 500 });
}

/** A signed POST to the minter: SigV4 for the Function URL, or a verify lab's bearer. */
function minterRequest(auth: GithubMinterAuth): (url: string, body: string) => Promise<Request> {
  const headers = { "Content-Type": "application/json" };
  if (auth.kind === "bearer") {
    return (url, body) => Promise.resolve(new Request(url, {
      method: "POST", body, headers: { ...headers, Authorization: `Bearer ${Redacted.value(auth.token)}` },
    }));
  }
  const client = new AwsClient({
    accessKeyId: auth.accessKeyId, secretAccessKey: Redacted.value(auth.secretAccessKey), service: "lambda", region: auth.region,
  });
  return (url, body) => client.sign(url, { method: "POST", body, headers });
}

/** The App's authority held by the minter. Cloud holds only the credential that asks it. */
export function makeGithubAuthorityMinter(minter: { readonly url: URL; readonly auth: GithubMinterAuth }): GithubAuthorityService {
  const request = minterRequest(minter.auth);
  const templates = githubWorkflowTemplates();

  const post = <S extends Schema.ConstraintDecoder<unknown>>(route: `/v1/${string}`, operation: GithubObservationOperation, body: MinterBody, schema: S) =>
    Effect.gen(function* () {
      const answered = yield* Effect.tryPromise({
        try: async (signal) => {
          const response = await fetch(await request(new URL(route, minter.url).toString(), JSON.stringify(body)), { signal, redirect: "error" });
          return { status: response.status, text: await response.text() };
        },
        catch: () => failure({ code: "request_failed", operation, retriable: true }),
      }).pipe(withinAnswerTime(operation));
      if (answered.status !== 200) return yield* minterError(operation, answered.status, answered.text);
      return yield* decodeAs(schema, answered.text, operation);
    });

  const installation: GithubAuthorityService["installation"] = (installationId) =>
    post("/v1/installation", "fetch_installation", { installation_id: installationId }, minterInstallationSchema);

  const readToken: GithubAuthorityService["readToken"] = (installationId, scope) => readSetToken(installationId, scope, installation, (permissions) =>
    post("/v1/token", "installation_token", { installation_id: installationId, repository_ids: scope?.repositoryIds, permissions }, minterTokenSchema).pipe(
      Effect.map((minted) => minted.token),
    ));

  return {
    readToken,
    installation,
    buildWorkflow: (input) => post("/v1/workflow", "fetch_workflow", { installation_id: input.installationId, repository_id: input.repositoryId }, minterWorkflowSchema).pipe(
      Effect.map((found) => ({
        fullName: found.full_name,
        defaultBranch: found.default_branch,
        state: found.state,
        template: found.canonical && found.digest !== null ? templates.get(found.digest) ?? null : null,
        dispatchable: found.canonical,
      })),
    ),
    buildRuns: (input) => post("/v1/runs", "list_push_runs", {
      installation_id: input.installationId, repository_id: input.repositoryId, head_sha: input.headSha, event: input.event,
    }, minterRunsSchema).pipe(Effect.map(({ runs }) => runs.map((run) => ({
      id: run.id, url: run.url, headSha: run.head_sha, event: run.event, status: run.status, conclusion: null, attempt: run.attempt,
    })))),
    buildRun: (input) => post("/v1/run", "fetch_run", { installation_id: input.installationId, repository_id: input.repositoryId, run_id: input.runId }, minterRunSchema).pipe(
      Effect.map((run) => ({ id: run.id, url: run.url, headSha: run.head_sha, event: run.event, status: run.status, conclusion: run.conclusion, attempt: run.attempt })),
    ),
    dispatchBuild: (input) => post("/v1/dispatch", "dispatch_workflow", {
      installation_id: input.installationId, repository_id: input.repositoryId, branch: input.branch, inputs: input.inputs,
    }, minterDispatchSchema).pipe(Effect.map((run) => ({ runId: run.run_id, runUrl: run.run_url, headSha: run.head_sha, workflowRef: run.workflow_ref }))),
    dispatchApprovedBuild: (input) => post("/v1/dispatch", "dispatch_workflow", {
      installation_id: input.installationId, repository_id: input.repositoryId, branch: input.branch, inputs: { commit: input.commit },
    }, minterDispatchSchema).pipe(Effect.map((run) => ({ runId: run.run_id, runUrl: run.run_url }))),
    cancelBuild: (input) => post("/v1/cancel", "cancel_run", { installation_id: input.installationId, repository_id: input.repositoryId, run_id: input.runId }, Schema.Struct({})).pipe(
      Effect.asVoid,
    ),
    rerunBuild: (input) => post("/v1/rerun", "rerun_run", { installation_id: input.installationId, repository_id: input.repositoryId, run_id: input.runId }, Schema.Struct({})).pipe(
      Effect.asVoid,
    ),
    postCheck: (input) => post("/v1/check", "create_check_run", {
      installation_id: input.installationId,
      repository_id: input.repositoryId,
      head_sha: input.headSha,
      name: input.name,
      external_id: input.externalId,
      status: "completed",
      conclusion: input.conclusion,
      details_url: input.detailsUrl,
      output: { title: input.title, summary: input.summary },
    }, minterCheckSchema).pipe(Effect.map((posted) => ({ checkRunId: posted.check_run_id }))),
    postComment: (input) => post("/v1/comment", input.line === null ? "delete_comment" : "create_comment", {
      installation_id: input.installationId, repository_id: input.repositoryId, number: input.number, body: input.line ?? undefined,
    }, minterCommentSchema).pipe(Effect.map((posted) => ({ commentId: posted.comment_id }))),
    connect: (code) => post("/v1/connect", "exchange_user_code", { code }, minterConnectSchema).pipe(Effect.map((found) => ({
      login: found.login,
      installations: found.installations.map((installation) => ({
        id: installation.id,
        account: { login: installation.account.login, type: installation.account.type, avatarUrl: installation.account.avatar_url },
        suspendedAt: installation.suspended_at,
        administers: installation.administers,
      })),
    }))),
  };
}

/** The minter when `GITHUB_MINTER_URL` is set, else this Cloud's own key. */
export const GithubAuthorityLive = Layer.effect(GithubAuthority, Effect.gen(function* () {
  const { authority } = (yield* AppConfig).github;
  return authority.mode === "minter" ? makeGithubAuthorityMinter(authority) : yield* makeGithubAuthorityLocal(authority);
}));
