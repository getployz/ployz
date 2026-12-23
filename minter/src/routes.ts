import type { AuditFacts, AuditLine, AuditSink } from "./audit.js";
import { field, Github, GithubError, isRecord, nullable, readJson, type MintedToken, type TokenPermissions } from "./github.js";
import { httpsUrl, id, ids, object, oneOf, optional, ReadLimitReached, Refusal, sha, strict, text, type Parsed, type Shape } from "./parse.js";
import {
  PLOYZ_CHECK_NAMES,
  PREVIEW_COMMENT_LINE,
  PREVIEW_COMMENT_MARKER,
  PREVIEW_COMMENT_MAX,
  READ_LIMITS,
  READ_SET,
  decideReadToken,
} from "./policy.js";
import { readLimit, type ReadLimit } from "./read-limit.js";

export interface MinterConfig {
  appId: string;
  clientId: string;
  clientSecret: string;
}

export interface MinterRequest {
  method: string;
  path: string;
  /** Who the transport authenticated: the IAM principal, or the local bearer. Null when it authenticated no one. */
  caller: string | null;
  body: unknown;
}

export interface MinterResponse {
  status: number;
  body: Record<string, unknown>;
}

interface Context {
  github: Github;
  config: MinterConfig;
  facts: AuditFacts;
  reads: ReadLimit;
  /** The minter's own token for the request's one repository, with the route's `own` permissions. Never returned. */
  own(): Promise<string>;
}

interface Route<S extends Shape> {
  body: S;
  own?: TokenPermissions;
  handle(body: Parsed<S>, context: Context): Promise<Record<string, unknown>>;
}

type AnyRoute = Route<Shape>;
const route = <S extends Shape>(row: Route<S>) => row as unknown as AnyRoute;

const CONNECT_CODE = /^[A-Za-z0-9_-]+$/;
const CHECK_CONCLUSIONS = ["success", "neutral", "failure", "cancelled", "skipped", "timed_out", "action_required"] as const;
const CHECK_PAGES = 10;
const COMMENT_PAGES = 10;
const INSTALLATION_PAGES = 10;

/**
 * Every route the minter serves, and the whole of what Cloud can ask it. `own` is the token the minter mints for
 * itself to do the route's work on one repository. No route returns that token, takes a GitHub path, or reads
 * Actions jobs, logs or artifacts.
 */
export const ROUTES: Readonly<Record<string, AnyRoute>> = {
  "/v1/token": route({
    body: { installation_id: id, repository_ids: optional(ids(100)), permissions: optional(object) },
    async handle(body, { github, facts, reads }) {
      if (body.repository_ids !== undefined) facts.repository_ids = body.repository_ids;
      if (body.permissions !== undefined) facts.permissions_asked = askedForAudit(body.permissions);
      const decided = decideReadToken(body.permissions, body.repository_ids);
      if (!decided.ok) throw new Refusal(decided.reason);
      const mint = async () => {
        const minted = await github.mint(body.installation_id, {
          permissions: decided.permissions,
          ...(decided.repositoryIds === undefined ? {} : { repositoryIds: decided.repositoryIds }),
        });
        facts.permissions_granted = minted.permissions;
        facts.token_expires_at = minted.expiresAt;
        const beyond = Object.entries(minted.permissions).find(([name, level]) => !Object.hasOwn(READ_SET, name) || level !== "read");
        if (beyond) throw new GithubError("installation_token_granted_more", { kind: "overbroad" });
        return { token: minted.token, expires_at: minted.expiresAt };
      };
      if (decided.reads === "metadata") return mint();
      const place = reads.take(body.installation_id, decided.repositoryIds[0]);
      try {
        if (place.full !== null) {
          facts.alarm = "read_limit";
          throw new ReadLimitReached(place.full === "installation"
            ? `over ${READ_LIMITS.perInstallation.refuse} repositories of one installation in an hour`
            : `over ${READ_LIMITS.overall.refuse} repositories in an hour`, place.retryAfterSeconds);
        }
        const answer = await mint().catch((error: unknown) => {
          place.failed();
          throw error;
        });
        if (place.granted()) facts.alarm = "reads_high";
        return answer;
      } finally {
        Object.assign(facts, reads.counts(body.installation_id));
      }
    },
  }),

  "/v1/installation": route({
    body: { installation_id: id },
    async handle(body, { github }) {
      const data = await github.app("fetch_installation", `/app/installations/${body.installation_id}`);
      return { url: field(data, "html_url", "string", "fetch_installation"), permissions: field(data, "permissions", "object", "fetch_installation") };
    },
  }),


  "/v1/check": route({
    body: {
      installation_id: id,
      repository_id: id,
      head_sha: sha,
      name: text(100),
      external_id: optional(text(200)),
      status: oneOf(["queued", "in_progress", "completed"]),
      conclusion: optional(oneOf(CHECK_CONCLUSIONS)),
      details_url: optional(httpsUrl),
      output: optional(object),
    },
    own: { checks: "write" },
    async handle(body, { github, config, facts, own }) {
      facts.check_name = body.name;
      facts.head_sha = body.head_sha;
      if (!PLOYZ_CHECK_NAMES.has(body.name)) throw new Refusal("check name is not a Ployz check");
      if ((body.status === "completed") !== (body.conclusion !== undefined)) throw new Refusal("conclusion goes with a completed status, and only with it");
      const output = body.output === undefined ? undefined : strict(body.output, { title: text(1000), summary: text(65535) }, "output");
      const token = await own();
      const repository = `/repositories/${body.repository_id}` as const;
      let existing: number | undefined;
      for (let page = 1; existing === undefined && page <= CHECK_PAGES; page++) {
        const query = new URLSearchParams({ check_name: body.name, filter: "all", per_page: "100", page: String(page) });
        const runs = field(await github.json("list_check_runs", token, "GET", `${repository}/commits/${body.head_sha}/check-runs?${query.toString()}`), "check_runs", "array", "list_check_runs");
        // GitHub returns a check posted without an external_id with an empty one.
        const match = runs.find((run) => ownCheckRun(run, config.appId) && (nullable(run, "external_id", "string", "list_check_runs") || undefined) === body.external_id);
        if (match !== undefined) existing = field(match, "id", "number", "list_check_runs");
        if (runs.length < 100) break;
      }
      const payload = {
        name: body.name,
        status: body.status,
        ...(body.conclusion === undefined ? {} : { conclusion: body.conclusion }),
        ...(body.external_id === undefined ? {} : { external_id: body.external_id }),
        ...(body.details_url === undefined ? {} : { details_url: body.details_url }),
        ...(output === undefined ? {} : { output }),
      };
      const posted = existing === undefined
        ? await github.json("create_check_run", token, "POST", `${repository}/check-runs`, { ...payload, head_sha: body.head_sha })
        : await github.json("update_check_run", token, "PATCH", `${repository}/check-runs/${existing}`, payload);
      return { check_run_id: field(posted, "id", "number", existing === undefined ? "create_check_run" : "update_check_run") };
    },
  }),

  "/v1/comment": route({
    body: { installation_id: id, repository_id: id, number: id, body: optional(text(PREVIEW_COMMENT_MAX, PREVIEW_COMMENT_LINE)) },
    own: { pull_requests: "write" },
    async handle(body, { github, config, facts, own }) {
      facts.pull_request = body.number;
      const token = await own();
      const repository = `/repositories/${body.repository_id}` as const;
      // Only a pull request's conversation: an issue's comments are no business of Cloud's.
      await github.json("fetch_pull_request", token, "GET", `${repository}/pulls/${body.number}`);
      let existing: { id: number; body: string | null } | undefined;
      for (let page = 1; existing === undefined && page <= COMMENT_PAGES; page++) {
        const comments = await github.json("list_comments", token, "GET", `${repository}/issues/${body.number}/comments?per_page=100&page=${page}`);
        if (!Array.isArray(comments)) throw new GithubError("list_comments", { kind: "unreadable" });
        const match = comments.find((comment) => ownComment(comment, config.appId));
        if (match !== undefined) existing = { id: field(match, "id", "number", "list_comments"), body: nullable(match, "body", "string", "list_comments") };
        if (comments.length < 100) break;
      }
      if (existing !== undefined) facts.comment_id = existing.id;
      if (body.body === undefined) {
        if (existing === undefined) return { comment_id: null };
        const deleted = await github.send("delete_comment", token, "DELETE", `${repository}/issues/comments/${existing.id}`, { allow: [404] });
        await deleted.body?.cancel();
        return { comment_id: null };
      }
      const wanted = `${PREVIEW_COMMENT_MARKER}\n${body.body}`;
      if (existing?.body === wanted) return { comment_id: existing.id };
      const posted = existing === undefined
        ? await github.json("create_comment", token, "POST", `${repository}/issues/${body.number}/comments`, { body: wanted })
        : await github.json("update_comment", token, "PATCH", `${repository}/issues/comments/${existing.id}`, { body: wanted });
      const commentId = field(posted, "id", "number", existing === undefined ? "create_comment" : "update_comment");
      facts.comment_id = commentId;
      return { comment_id: commentId };
    },
  }),

  "/v1/connect": route({
    body: { code: text(512, CONNECT_CODE) },
    async handle(body, { github, config }) {
      const token = await github.exchangeCode(config.clientId, config.clientSecret, body.code);
      const login = field(await github.json("read_user", token, "GET", "/user"), "login", "string", "read_user");
      const installations: Record<string, unknown>[] = [];
      for (let page = 1; page <= INSTALLATION_PAGES; page++) {
        const listed = field(await github.json("list_user_installations", token, "GET", `/user/installations?per_page=100&page=${page}`), "installations", "array", "list_user_installations");
        for (const installation of listed) {
          const account = field(installation, "account", "object", "list_user_installations");
          installations.push({
            id: field(installation, "id", "number", "list_user_installations"),
            account: {
              login: field(account, "login", "string", "list_user_installations"),
              type: field(account, "type", "string", "list_user_installations"),
              avatar_url: nullable(account, "avatar_url", "string", "list_user_installations"),
            },
            suspended_at: nullable(installation, "suspended_at", "string", "list_user_installations"),
          });
        }
        if (listed.length < 100) break;
      }
      // Null when GitHub won't say, such as an Organization whose SSO the person hasn't signed in to: Cloud fails the
      // connect only when it chose that installation.
      const administers = async (account: { login: string; type: string }): Promise<boolean | null> => {
        if (account.type !== "Organization") return account.type === "User" && account.login.toLowerCase() === login.toLowerCase();
        try {
          const membership = await github.send("read_user_membership", token, "GET", `/user/memberships/orgs/${encodeURIComponent(account.login)}`, { allow: [404] });
          if (membership.status === 404) {
            await membership.body?.cancel();
            return false;
          }
          const data = await readJson(membership, "read_user_membership");
          return field(data, "state", "string", "read_user_membership") === "active" && field(data, "role", "string", "read_user_membership") === "admin";
        } catch (error) {
          if (error instanceof GithubError) return null;
          throw error;
        }
      };
      for (let start = 0; start < installations.length; start += 8) {
        await Promise.all(installations.slice(start, start + 8).map(async (installation) => {
          installation["administers"] = await administers(installation["account"] as { login: string; type: string });
        }));
      }
      return { login, installations };
    },
  }),
};

/** What a token request asked for, cut to a size an audit line can hold whatever the caller sent. */
function askedForAudit(asked: Record<string, unknown>): Record<string, string> {
  return Object.fromEntries(Object.entries(asked).slice(0, 20).map(([name, level]) => [name.slice(0, 64), String(level).slice(0, 16)]));
}

function ownCheckRun(run: unknown, appId: string): boolean {
  const app = isRecord(run) ? run["app"] : undefined;
  return isRecord(app) && String(app["id"]) === appId;
}

/** The App's own comment, which starts with the marker the comment route writes. */
function ownComment(comment: unknown, appId: string): boolean {
  const app = isRecord(comment) ? comment["performed_via_github_app"] : undefined;
  const text = isRecord(comment) ? comment["body"] : undefined;
  return isRecord(app) && String(app["id"]) === appId && typeof text === "string" && text.startsWith(`${PREVIEW_COMMENT_MARKER}\n`);
}

/** An own token is reused until this long before GitHub expires it, so none expires mid-route. */
const OWN_TOKEN_MARGIN_MS = 10 * 60_000;
const OWN_TOKENS = 1024;

/**
 * The minter's own tokens, one per repository and permission set, kept until shortly before they expire. They never
 * leave the process. A mint that fails is forgotten, so the next request mints again.
 */
type OwnTokens = ReturnType<typeof ownTokens>;

function ownTokens(github: Github, now: () => number) {
  const kept = new Map<string, Promise<MintedToken>>();
  const keyOf = (installationId: number, repositoryId: number, permissions: TokenPermissions) =>
    `${installationId}:${repositoryId}:${JSON.stringify(Object.entries(permissions).sort())}`;
  /** Drop a kept token GitHub no longer takes, so the next request mints again. */
  const forget = (installationId: number, repositoryId: number, permissions: TokenPermissions) => {
    kept.delete(keyOf(installationId, repositoryId, permissions));
  };
  const token = async (installationId: number, repositoryId: number, permissions: TokenPermissions): Promise<string> => {
    const key = keyOf(installationId, repositoryId, permissions);
    const held = kept.get(key);
    if (held !== undefined) {
      const token = await held.catch(() => null);
      if (token !== null && Date.parse(token.expiresAt) - OWN_TOKEN_MARGIN_MS > now()) return token.token;
      if (kept.get(key) === held) kept.delete(key);
    }
    const minting = github.mint(installationId, { permissions, repositoryIds: [repositoryId] });
    kept.set(key, minting);
    if (kept.size > OWN_TOKENS) kept.delete(kept.keys().next().value as string);
    try {
      return (await minting).token;
    } catch (error) {
      if (kept.get(key) === minting) kept.delete(key);
      throw error;
    }
  };
  return { token, forget };
}

/** Serves one request and writes its one audit line, whatever happens. */
export function createMinter(deps: { github: Github; config: MinterConfig; audit: AuditSink; now?: () => number }) {
  const now = deps.now ?? Date.now;
  const own = ownTokens(deps.github, now);
  const reads = readLimit(now);
  return async function handle(request: MinterRequest): Promise<MinterResponse> {
    const started = now();
    const facts: AuditFacts = {};
    const row = Object.hasOwn(ROUTES, request.path) ? ROUTES[request.path] : undefined;
    let response: MinterResponse;
    let outcome: AuditLine["outcome"] = "granted";
    let reason: string | undefined;
    try {
      if (request.caller === null) {
        outcome = "refused";
        reason = "unauthenticated";
        response = { status: 403, body: { error: "unauthenticated" } };
      } else if (request.method !== "POST") {
        outcome = "refused";
        reason = "method is not POST";
        response = { status: 405, body: { error: "method_not_allowed" } };
      } else if (row === undefined) {
        outcome = "refused";
        reason = "unknown route";
        response = { status: 404, body: { error: "not_found" } };
      } else {
        response = { status: 200, body: await serve(row, request.body, { ...deps, own, reads }, facts) };
      }
    } catch (error) {
      if (error instanceof ReadLimitReached) {
        outcome = "refused";
        reason = error.reason;
        response = { status: 429, body: { error: "read_limit", reason: error.reason, retry_after: error.retryAfterSeconds } };
      } else if (error instanceof Refusal) {
        outcome = "refused";
        reason = error.reason;
        response = { status: 400, body: { error: "refused", reason: error.reason } };
      } else if (error instanceof GithubError) {
        outcome = "failed";
        reason = `github ${error.operation}`;
        const { failure } = error;
        if (failure.kind === "status") facts.github_status = failure.status;
        const detail = failure.kind !== "status"
          ? {}
          : { status: failure.status, ...(failure.retryAfter === null ? {} : { retry_after: failure.retryAfter }) };
        response = { status: 502, body: { error: "github", operation: error.operation, failure: failure.kind, ...detail } };
      } else {
        outcome = "failed";
        reason = "internal";
        response = { status: 500, body: { error: "internal" } };
      }
    }
    deps.audit({
      time: new Date(started).toISOString(),
      caller: request.caller ?? "unauthenticated",
      route: row === undefined ? request.path.slice(0, 64) : request.path,
      outcome,
      ...(reason === undefined ? {} : { reason }),
      ...facts,
      duration_ms: now() - started,
    });
    return response;
  };
}

async function serve(row: AnyRoute, raw: unknown, deps: { github: Github; config: MinterConfig; own: OwnTokens; reads: ReadLimit }, facts: AuditFacts) {
  const body = strict(raw, row.body);
  const installationId = body["installation_id"];
  const repositoryId = body["repository_id"];
  if (typeof installationId === "number") facts.installation_id = installationId;
  if (typeof repositoryId === "number") facts.repository_ids = [repositoryId];
  const own = () => {
    if (row.own === undefined || typeof installationId !== "number" || typeof repositoryId !== "number") {
      throw new Error("this route mints no token of its own");
    }
    return deps.own.token(installationId, repositoryId, row.own);
  };
  try {
    return await row.handle(body, { github: deps.github, config: deps.config, facts, reads: deps.reads, own });
  } catch (error) {
    // GitHub revoked the kept token, as when the installation was suspended: the next request mints again.
    if (error instanceof GithubError && error.failure.kind === "status" && error.failure.status === 401
      && row.own !== undefined && typeof installationId === "number" && typeof repositoryId === "number") {
      deps.own.forget(installationId, repositoryId, row.own);
    }
    throw error;
  }
}
