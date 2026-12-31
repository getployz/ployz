// The fake GitHub a FAKE_GITHUB=1 verify lab points every GitHub URL at: the App's API, its install and OAuth pages,
// tarballs, and a control route that signs and posts webhooks to Cloud. up.sh runs it with runner.mjs until down.sh
// stops it. Prints `VERIFY_FAKE_GITHUB <url>` once listening, then one line per request.
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { createHash, createHmac, generateKeyPairSync, randomBytes, randomUUID, sign } from "node:crypto";
import { chmodSync, createWriteStream, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { tmpdir } from "node:os";
import { dirname, resolve } from "node:path";
import { gzipSync } from "node:zlib";
import { GITHUB_BUILDER_COMMIT, GITHUB_RULE_WORKFLOW } from "#/modules/github/github-build-workflow";

type User = { id: number; login: string; name: string; email: string };
type Repository = {
  id: number; name: string; private: boolean; default_branch: string; branches: string[];
  awaitsGrant?: boolean;
  cloneableCommits?: boolean;
  files: Record<string, string>;
  pullRequests?: PullRequestSeed[];
};
type PullRequest = {
  number: number; title: string; author: string; head_branch: string; head_sha: string; base_branch: string;
  state: "open" | "closed"; merged: boolean; merge_commit_sha: string | null; commits: number; updated_at: string;
};
type PullRequestSeed = Pick<PullRequest, "number" | "head_branch"> & Partial<PullRequest>;
type WebhookInput = {
  event?: string; action?: string; installation?: number; sender?: string; repositories?: string[];
  repository?: string; number?: number; head_branch?: string; target_branch?: string; merged?: boolean;
  ref?: string; head_sha?: string; conclusion?: string; run_id?: number;
  /** What a push changes, by path; only for a repository without cloneableCommits. */
  files?: Record<string, string>;
};
/** A pull request's comment; `app` when the App wrote it. */
type Comment = { id: number; body: string; app: boolean; created_at: string };
type CheckRun = {
  id: number; name: string; external_id: string; status: string; conclusion: string | null; details_url: string | null;
  output: { title?: string; summary?: string };
};
type Run = {
  repository: string; head_sha: string; event: string; status: "in_progress" | "completed"; conclusion: string | null;
  head_branch?: string; run_attempt?: number;
};
type Attempt = { number: number; secret: string; runner?: ChildProcess; cancelled?: boolean };
type RuleRun = { installation: Installation; repository: Repository; commit: string; actor: User; attempt?: Attempt };
/** `users` reach the installation; on an Organization only `admins` own it, the rest collaborate on a repository. */
type Installation = {
  id: number;
  account: { id: number; login: string; type: "User" | "Organization" };
  /** What the installation accepted: a token asking for more is refused with 422, as on GitHub. */
  permissions?: Record<string, "read" | "write">;
  users: string[];
  admins?: string[];
  repositories: Repository[];
};
type Fixture = {
  app: { slug: string; afterInstall: { callbackPath: string | null } };
  users: User[];
  installations: Installation[];
};

const FIXTURE_PATH = ".verify/github.json";
const STATE = resolve(tmpdir(), `ployz-fake-github-${createHash("sha1").update(process.cwd()).digest("hex").slice(0, 12)}`);
const BUILD_WORKFLOW = ".github/workflows/ployz-build.yml";
const GITHUB_ACTIONS_APP = { id: 15368, slug: "github-actions" };
const APP_ID = Number(process.env["GITHUB_APP_ID"] ?? 1);
const PERMISSIONS = { metadata: "read", contents: "read", pull_requests: "write", checks: "write", actions: "write" } as const;
const SUSPENDED = { status: 403, json: { message: "This installation has been suspended" } } as const;
const site = {
  "Dockerfile": "FROM nginx:1.27-alpine\nCOPY index.html /usr/share/nginx/html/index.html\n",
  "index.html": "<!doctype html><title>fake</title><h1>Hello from the fake GitHub</h1>\n",
};
/** Folders to build from, one with a Dockerfile and one without. */
const monorepo = {
  "apps/site/Dockerfile": site.Dockerfile, "apps/site/index.html": site["index.html"],
  "apps/api/package.json": '{"name":"api","scripts":{"start":"node index.js"}}\n', "apps/api/index.js": 'require("http").createServer((_, r) => r.end("api")).listen(3000);\n',
};
const repository = (id: number, name: string, extra: Partial<Repository> = {}): Repository =>
  ({ id, name, private: true, default_branch: "main", branches: ["main", "dev"], files: site, ...extra });
const DEFAULT_FIXTURE: Fixture = {
  app: { slug: "ployz-verify", afterInstall: { callbackPath: "/api/github/callback" } },
  users: [
    { id: 9001, login: "ada", name: "Ada Lovelace", email: "ada@example.com" },
    { id: 9002, login: "grace", name: "Grace Hopper", email: "grace@example.com" },
    { id: 9003, login: "bob", name: "Bob Bobson", email: "bob@example.com" },
    { id: 9004, login: "mallory", name: "Mallory Outside", email: "mallory@example.com" },
  ],
  installations: [
    { id: 7, account: { id: 5001, login: "acme", type: "Organization" }, users: ["ada", "grace", "mallory"], admins: ["ada", "grace"], repositories: [
      repository(4242, "blog", { private: false }), repository(4243, "web", { files: { ...site, ...monorepo } }), repository(4244, "docs", { awaitsGrant: true }),
      repository(4245, "rules", { cloneableCommits: true, files: { ...site, ".github/workflows/ployz-build.yml": GITHUB_RULE_WORKFLOW } }),
    ] },
    { id: 8, account: { id: 9001, login: "ada", type: "User" }, users: ["ada"], repositories: [repository(4250, "notes")] },
    { id: 9, account: { id: 5003, login: "hopper-labs", type: "Organization" }, users: ["grace"], admins: ["grace"], repositories: [repository(4260, "compiler")] },
    { id: 10, account: { id: 9003, login: "bob", type: "User" }, users: ["bob"], repositories: [repository(4270, "shop")] },
  ],
};

/**
 * `edited` with every default it lacks: missing keys, and entries of an id-keyed list whose id it doesn't have.
 * What it has wins, so edits survive; an entry deleted from a default list comes back.
 */
function withDefaults(edited: unknown, defaults: unknown): unknown {
  const idOf = (entry: unknown) => (typeof entry === "object" && entry !== null && "id" in entry ? entry.id : undefined);
  if (Array.isArray(edited) && Array.isArray(defaults) && defaults.every((entry) => idOf(entry) !== undefined)) {
    const merged = edited.map((entry) => withDefaults(entry, defaults.find((d) => idOf(d) === idOf(entry))));
    return [...merged, ...defaults.filter((d) => !edited.some((entry) => idOf(entry) === idOf(d)))];
  }
  if (typeof edited !== "object" || edited === null || Array.isArray(edited)) return edited ?? defaults;
  if (typeof defaults !== "object" || defaults === null || Array.isArray(defaults)) return edited;
  const merged: Record<string, unknown> = { ...defaults };
  for (const [key, value] of Object.entries(edited)) merged[key] = withDefaults(value, (defaults as Record<string, unknown>)[key]);
  return merged;
}

function loadFixture(): Fixture {
  const fixture = existsSync(FIXTURE_PATH)
    ? withDefaults(JSON.parse(readFileSync(FIXTURE_PATH, "utf8")), DEFAULT_FIXTURE) as Fixture
    : DEFAULT_FIXTURE;
  mkdirSync(dirname(FIXTURE_PATH), { recursive: true });
  writeFileSync(FIXTURE_PATH, `${JSON.stringify(fixture, null, 2)}\n`);
  return fixture;
}

const FAKE_EPOCH = Date.UTC(2026, 11, 1, 12);
const HISTORY = ["Ship the search page", "Fix the cart total rounding", "Add the orders export\n\nCSV for finance.", "Bump dependencies", "Cache product images"];
const sha1 = (...parts: string[]) => createHash("sha1").update(parts.join("\0")).digest("hex");
const token = (prefix: string) => `${prefix}_${randomBytes(18).toString("hex")}`;

export async function run() {
  const fixture = loadFixture();
  const cloud = process.env["FAKE_GITHUB_CLOUD_URL"] ?? "";
  const webhookSecret = process.env["GITHUB_APP_WEBHOOK_SECRET"] ?? "";
  const removedInstallations = new Set<number>();
  const hidden = new Set(fixture.installations.flatMap((i) => i.repositories.filter((r) => r.awaitsGrant).map((r) => r.id)));
  const installationTokens = new Map<string, number>();
  const tokenPermissions = new Map<string, Record<string, string>>();
  /** The repositories a token was minted for; a token with none here covers its whole installation. */
  const tokenRepositories = new Map<string, readonly number[]>();
  const comments = new Map<string, Comment[]>();
  const checkRuns = new Map<string, CheckRun[]>();
  let commentId = 70001;
  const userTokens = new Map<string, User>();
  const codes = new Map<string, User>();
  let origin = "";
  let checkRunId = 1;
  let checkSuiteId = 1;
  let runId = 30001;
  const suspended = new Map<number, User>();
  const pulls = new Map<string, PullRequest>();
  const checkSuites = new Map<number, { repositoryId: number; suite: object }>();
  const runs = new Map<number, Run>();
  const signingKey = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const jwk = { ...signingKey.publicKey.export({ format: "jwk" }), kid: "verify-1", alg: "RS256", use: "sig" };

  const user = (login: string | undefined) => fixture.users.find((u) => u.login === login);
  const installation = (id: number) =>
    removedInstallations.has(id) ? undefined : fixture.installations.find((i) => i.id === id);
  const listed = (i: Installation) => i.repositories.filter((r) => !hidden.has(r.id));
  const fullName = (i: Installation, r: Repository) => `${i.account.login}/${r.name}`;
  const located = fixture.installations.flatMap((i) => i.repositories.map((r) => ({ installation: i, repository: r })));
  // A merged pull request moves its base branch to the merge commit, as on GitHub; other branches keep their fixture head.
  const merges = new Map<string, string>();
  const commitSha = (i: Installation, r: Repository, branch: string) =>
    merges.get(`${r.id}:${branch}`) ?? sha1("commit", fullName(i, r), branch, JSON.stringify(r.files));

  const bare = (r: Repository) => resolve(STATE, "git", `${r.id}.git`);
  const git = (r: Repository, ...args: string[]) => execFileSync("git", ["--git-dir", bare(r), ...args], {
    encoding: "utf8",
    env: {
      ...process.env, GIT_INDEX_FILE: `${bare(r)}/fake-index`, GIT_WORK_TREE: `${bare(r)}/fake-tree`,
      GIT_AUTHOR_NAME: "Ada Lovelace", GIT_AUTHOR_EMAIL: "ada@example.com", GIT_COMMITTER_NAME: "Ada Lovelace", GIT_COMMITTER_EMAIL: "ada@example.com",
    },
  }).trim();
  mkdirSync(STATE, { recursive: true, mode: 0o700 });
  chmodSync(STATE, 0o700);
  rmSync(resolve(STATE, "git"), { recursive: true, force: true });
  for (const { repository: r } of located.filter(({ repository: r }) => r.cloneableCommits)) {
    for (const [path, content] of Object.entries(r.files)) {
      mkdirSync(dirname(`${bare(r)}/fake-tree/${path}`), { recursive: true });
      writeFileSync(`${bare(r)}/fake-tree/${path}`, content);
    }
    execFileSync("git", ["init", "-q", "--bare", "--initial-branch", r.default_branch, bare(r)]);
    git(r, "add", "-A");
    const root = git(r, "commit-tree", git(r, "write-tree"), "-m", "Initial commit");
    for (const branch of r.branches) {
      git(r, "update-ref", `refs/heads/${branch}`, root);
      merges.set(`${r.id}:${branch}`, root);
    }
  }
  const pushCommit = (r: Repository, branch: string) => {
    const head = git(r, "rev-parse", `refs/heads/${branch}`);
    const next = git(r, "commit-tree", `${head}^{tree}`, "-p", head, "-m", `Push ${randomUUID()}`);
    git(r, "update-ref", `refs/heads/${branch}`, next);
    merges.set(`${r.id}:${branch}`, next);
    return next;
  };
  const treeSha = (commit: string) => sha1("tree", commit);
  const shaOrBranchHead = (i: Installation, r: Repository, ref: string) => {
    if (/^[0-9a-f]{40}$/.test(ref)) return ref;
    const branch = r.branches.find((b) => b === ref);
    return branch === undefined ? undefined : commitSha(i, r, branch);
  };

  const history = (i: Installation, r: Repository, branch: string) => {
    const head = commitSha(i, r, branch);
    return HISTORY.map((message, k) => ({ sha: k === 0 ? head : sha1("history", head, String(k)), message, at: FAKE_EPOCH - k * 3_600_000 }));
  };
  const commitJson = ({ sha, message, at }: { sha: string; message: string; at: number }) => ({
    sha, commit: { tree: { sha: treeSha(sha) }, message, author: { name: "Ada Lovelace" }, committer: { date: new Date(at).toISOString() } },
    author: { login: "ada" },
  });

  const pullKey = (r: Repository, number: number) => `${r.id}#${number}`;
  const pullRequest = (i: Installation, r: Repository, seed: PullRequestSeed): PullRequest => ({
    title: `Pull request #${seed.number}`, author: i.users[0] ?? "ghost", head_sha: commitSha(i, r, seed.head_branch),
    base_branch: r.default_branch, state: "open", merged: false, merge_commit_sha: null, commits: 1,
    updated_at: "2026-10-01T00:00:00Z", ...seed,
  });
  for (const { installation: i, repository: r } of located) {
    for (const seed of r.pullRequests ?? []) pulls.set(pullKey(r, seed.number), pullRequest(i, r, seed));
  }

  const repositoryJson = (i: Installation, r: Repository) => ({
    id: r.id, node_id: `R_${r.id}`, name: r.name, full_name: fullName(i, r), private: r.private,
    owner: { id: i.account.id, login: i.account.login, type: i.account.type }, default_branch: r.default_branch,
    html_url: `${origin}/${fullName(i, r)}`, updated_at: "2026-10-01T00:00:00Z",
  });
  const installationJson = (i: Installation) => ({
    id: i.id, app_slug: fixture.app.slug, target_type: i.account.type,
    account: { id: i.account.id, login: i.account.login, type: i.account.type, avatar_url: `${origin}/${i.account.login}.png` },
    html_url: i.account.type === "Organization"
      ? `${origin}/organizations/${i.account.login}/settings/installations/${i.id}`
      : `${origin}/settings/installations/${i.id}`,
    permissions: i.permissions ?? PERMISSIONS,
    repository_selection: "selected",
    ...suspension(i),
  });
  const suspension = (i: Installation) => {
    const by = suspended.get(i.id);
    return by === undefined
      ? { suspended_at: null, suspended_by: null }
      : { suspended_at: "2026-10-01T00:00:00Z", suspended_by: { id: by.id, login: by.login, type: "User" } };
  };
  const pullJson = (i: Installation, r: Repository, p: PullRequest) => ({
    number: p.number, state: p.state, title: p.title, user: { id: user(p.author)?.id ?? 1, login: p.author, type: "User" },
    head: { ref: p.head_branch, sha: p.head_sha, repo: repositoryJson(i, r) },
    base: { ref: p.base_branch, sha: commitSha(i, r, p.base_branch), repo: repositoryJson(i, r) },
    merged: p.merged, merge_commit_sha: p.merge_commit_sha, commits: p.commits, updated_at: p.updated_at,
    html_url: `${origin}/${fullName(i, r)}/pull/${p.number}`,
  });

  type Caller = { installationId?: number; user?: User; permissions?: Record<string, string>; repositoryIds?: readonly number[] };
  const caller = (request: IncomingMessage): Caller => {
    const bearer = /^(?:Bearer|token) (.+)$/.exec(request.headers.authorization ?? "")?.[1] ?? "";
    return { installationId: installationTokens.get(bearer), user: userTokens.get(bearer), permissions: tokenPermissions.get(bearer), repositoryIds: tokenRepositories.get(bearer) };
  };
  const canWrite = (who: Caller, permission: string) => who.permissions?.[permission] === "write";
  const FORBIDDEN: Reply = { status: 403, json: { message: "Resource not accessible by integration" } };
  /** Whether an installation token lacks the permission GitHub wants for a read of a private repository. */
  const mayNotRead = (who: Caller, r: Repository, rest: string, method: string) => {
    if (method !== "GET" || !r.private || who.permissions === undefined) return false;
    const needed = rest === "" || rest.startsWith("/collaborators/") ? "metadata"
      : /^\/(pulls|issues)\//.test(rest) ? "pull_requests"
      : /^\/(check-suites\/|check-runs|commits\/[0-9a-f]{40}\/check-runs$)/.test(rest) ? "checks"
      : rest.startsWith("/actions/") ? "actions" : "contents";
    return needed !== "metadata" && who.permissions[needed] === undefined;
  };

  const commentJson = (c: Comment) => ({
    id: c.id, body: c.body, created_at: c.created_at, updated_at: c.created_at,
    user: c.app ? { login: `${fixture.app.slug}[bot]`, type: "Bot" } : { login: "ada", type: "User" },
    performed_via_github_app: c.app ? { id: APP_ID, slug: fixture.app.slug } : null,
  });
  /** A pull request's conversation: GET lists it, POST adds to it. Pull requests: write writes, as on GitHub. */
  function pullComments(who: Caller, r: Repository, number: number, method: string, body: string): Reply {
    if (!pulls.has(pullKey(r, number))) return notFound;
    const list = comments.get(pullKey(r, number)) ?? [];
    comments.set(pullKey(r, number), list);
    if (method === "GET") return { status: 200, json: list.map(commentJson) };
    if (method !== "POST") return notFound;
    if (!canWrite(who, "pull_requests")) return FORBIDDEN;
    const made: Comment = { id: commentId++, body: (JSON.parse(body || "{}") as { body?: string }).body ?? "", app: true, created_at: new Date().toISOString() };
    list.push(made);
    return { status: 201, json: commentJson(made) };
  }
  function editComment(who: Caller, r: Repository, id: number, method: string, body: string): Reply {
    const [key, list] = [...comments].find(([k, each]) => k.startsWith(`${r.id}#`) && each.some((c) => c.id === id)) ?? [];
    const found = list?.find((c) => c.id === id);
    if (!key || !list || !found) return notFound;
    if (!canWrite(who, "pull_requests")) return FORBIDDEN;
    if (method === "DELETE") {
      comments.set(key, list.filter((c) => c.id !== id));
      return { status: 204 };
    }
    if (method !== "PATCH") return notFound;
    found.body = (JSON.parse(body || "{}") as { body?: string }).body ?? found.body;
    return { status: 200, json: commentJson(found) };
  }
  const checkRunJson = (run: CheckRun) => ({ ...run, app: { id: APP_ID, slug: fixture.app.slug } });
  /** The App's check runs on a commit, kept so a later post updates in place and the pull request page shows them. */
  function checkRunRoute(who: Caller, r: Repository, rest: string, url: URL, method: string, body: string): Reply | undefined {
    let n: RegExpExecArray | null;
    if ((n = /^\/commits\/([0-9a-f]{40})\/check-runs$/.exec(rest))) {
      const name = url.searchParams.get("check_name");
      const listed = (checkRuns.get(`${r.id}:${n[1]}`) ?? []).filter((run) => name === null || run.name === name);
      return { status: 200, json: { total_count: listed.length, check_runs: listed.map(checkRunJson) } };
    }
    if (!(n = /^\/check-runs(?:\/(\d+))?$/.exec(rest)) || method === "GET") return undefined;
    if (!canWrite(who, "checks")) return FORBIDDEN;
    const sent = JSON.parse(body || "{}") as Partial<CheckRun> & { head_sha?: string };
    const fields = {
      name: sent.name ?? "", external_id: sent.external_id ?? "", status: sent.status ?? "completed", conclusion: sent.conclusion ?? null,
      details_url: sent.details_url ?? null, output: sent.output ?? {},
    };
    if (n[1] === undefined) {
      const run: CheckRun = { id: checkRunId++, ...fields };
      const key = `${r.id}:${sent.head_sha ?? ""}`;
      checkRuns.set(key, [...(checkRuns.get(key) ?? []), run]);
      return { status: 201, json: checkRunJson(run) };
    }
    const run = [...checkRuns].filter(([key]) => key.startsWith(`${r.id}:`)).flatMap(([, runs]) => runs).find((each) => each.id === Number(n?.[1]));
    if (!run) return notFound;
    Object.assign(run, fields);
    return { status: 200, json: checkRunJson(run) };
  }
  /** Markdown links in a comment or check summary as HTML, everything else as text. */
  const linked = (text: string) => text
    .replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
    .replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, '<a href="$2">$1</a>').replaceAll("\n", "<br>");
  /** The pull request as a person sees it on GitHub: its checks, then its conversation. */
  function pullPage(i: Installation, r: Repository, p: PullRequest) {
    const runs = checkRuns.get(`${r.id}:${p.head_sha}`) ?? [];
    const checks = runs.map((run) => `<li><b>${linked(run.name)}</b> ${run.conclusion ?? run.status}: ${linked(run.output.title ?? "")}`
      + `${run.details_url ? ` <a href="${run.details_url}">Details</a>` : ""}<div style="color:#555">${linked(run.output.summary ?? "")}</div></li>`).join("");
    const conversation = (comments.get(pullKey(r, p.number)) ?? []).map((c) => `<li style="margin:1rem 0;padding:1rem;border:1px solid #ddd;border-radius:6px">`
      + `<b>${c.app ? `${fixture.app.slug}[bot]` : "ada"}</b><div>${linked(c.body.replace(/^<!--[^]*?-->\n?/, ""))}</div></li>`).join("");
    return `<!doctype html><meta charset="utf-8"><title>${p.title} · ${fullName(i, r)}#${p.number}</title><body style="font-family:system-ui;margin:3rem;max-width:56rem">`
      + `<h1>${p.title} <span style="color:#888">#${p.number}</span></h1><p>${p.state} · ${p.author} wants to merge ${p.head_branch} into ${p.base_branch} · ${p.head_sha.slice(0, 7)}</p>`
      + `<h2>Conversation</h2><ul style="list-style:none;padding:0">${conversation || "<li>No comments</li>"}</ul>`
      + `<h2>Checks</h2><ul>${checks || "<li>No checks</li>"}</ul></body>`;
  }
  const granted = (i: Installation, r: Repository) => installation(i.id) !== undefined && !hidden.has(r.id);
  const readable = (who: Caller, i: Installation, r: Repository) =>
    !r.private || (granted(i, r)
      && ((who.installationId === i.id && (who.repositoryIds?.includes(r.id) ?? true)) || (who.user !== undefined && i.users.includes(who.user.login))));
  const byName = (who: Caller, owner: string, name: string) =>
    located.find(({ installation: i, repository: r }) => i.account.login === owner && r.name === name && readable(who, i, r));

  async function webhook(event: string, payload: object) {
    const body = JSON.stringify(payload);
    const signature = `sha256=${createHmac("sha256", webhookSecret).update(body).digest("hex")}`;
    const response = await fetch(`${cloud}/api/github/webhook`, {
      method: "POST", body,
      headers: { "content-type": "application/json", "x-github-event": event, "x-github-delivery": randomUUID(), "x-hub-signature-256": signature },
    });
    return { status: response.status, body: await response.text() };
  }
  const sender = (u: User) => ({ id: u.id, login: u.login, type: "User" });

  const ruleRuns = new Map<number, RuleRun>();
  const ployz = process.env["FAKE_GITHUB_PLOYZ"];
  /** The file holding the repository variable PLOYZ_CLUSTER, written once the lab's Servers enroll. */
  const clusterFile = process.env["FAKE_GITHUB_CLUSTER"];
  const ruleWorkflow = (r: Repository) => r.files[BUILD_WORKFLOW] === GITHUB_RULE_WORKFLOW;

  function startRun(i: Installation, r: Repository, input: { branch: string; head: string; commit: string; event: string; actor: User }) {
    const id = runId++;
    runs.set(id, { repository: fullName(i, r), head_sha: input.head, head_branch: input.branch, event: input.event, status: "in_progress", conclusion: null, run_attempt: 1 });
    ruleRuns.set(id, { installation: i, repository: r, commit: input.commit, actor: input.actor });
    runJob(id);
    return id;
  }

  /** The job's `github.token`: it reads the contents of its own repository and nothing else. */
  function jobReader({ installation: i, repository: r }: RuleRun) {
    const minted = token("ghs");
    installationTokens.set(minted, i.id);
    tokenPermissions.set(minted, { contents: "read", metadata: "read" });
    tokenRepositories.set(minted, [r.id]);
    return minted;
  }

  function runJob(id: number) {
    const run = runs.get(id);
    const rule = ruleRuns.get(id);
    if (!ployz || !run || !rule) return;
    const attempt: Attempt = { number: run.run_attempt ?? 1, secret: token("oidc") };
    rule.attempt = attempt;
    const work = resolve(STATE, "runs", `${id}-${attempt.number}`);
    const logPath = resolve(STATE, "logs", `${id}-${attempt.number}.log`);
    rmSync(work, { recursive: true, force: true });
    mkdirSync(`${work}/tmp`, { recursive: true, mode: 0o700 });
    mkdirSync(dirname(logPath), { recursive: true, mode: 0o700 });
    const log = createWriteStream(logPath, { mode: 0o600 });
    let finished = false;
    const complete = (code: number, result = "") => {
      if (finished) return;
      finished = true;
      log.end(result.replace(/("imageToken"\s*:\s*")[^"]*"/g, '$1[redacted]"'));
      rmSync(work, { recursive: true, force: true });
      if (rule.attempt !== attempt) {
        console.log(`${new Date().toISOString()} run ${id} attempt ${attempt.number} exited ${code} after a rerun replaced it`);
        return;
      }
      finishJob(id, code);
    };
    const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^(PLOYZ_|GITHUB_|ACTIONS_|FAKE_GITHUB)/.test(name)));
    try {
      execFileSync("git", ["clone", "-q", bare(rule.repository), `${work}/source`]);
      execFileSync("git", ["-C", `${work}/source`, "checkout", "-q", "--detach", rule.commit]);
    } catch (error) {
      log.write(`checkout failed: ${String(error)}\n`);
      complete(1);
      return;
    }
    const cluster = clusterFile && existsSync(clusterFile) ? readFileSync(clusterFile, "utf8").trim() : "";
    const child = spawn(ployz, ["build", "--cluster", cluster, "--commit", rule.commit, "--source", `${work}/source`, "--events", `${work}/events.jsonl`], {
      env: {
        ...environment, TMPDIR: `${work}/tmp`, PLOYZ_CONFIG: `${work}/config.yaml`,
        ACTIONS_ID_TOKEN_REQUEST_URL: `${origin}/_fake/actions/token?run_id=${id}`, ACTIONS_ID_TOKEN_REQUEST_TOKEN: attempt.secret,
        PLOYZ_GITHUB_READER: jobReader(rule), GITHUB_RUN_ID: String(id), GITHUB_RUN_ATTEMPT: String(attempt.number),
      },
      stdio: ["ignore", "pipe", "pipe"],
    });
    attempt.runner = child;
    let result = "";
    child.stdout.on("data", (chunk: Buffer) => { result += chunk.toString(); });
    child.stderr.pipe(log, { end: false });
    console.log(`${new Date().toISOString()} run ${id} attempt ${attempt.number}: ployz build --cluster ${cluster} --commit ${rule.commit} (log ${logPath})`);
    child.on("error", (error) => {
      if (child.pid !== undefined) return;
      log.write(`spawn failed: ${String(error)}\n`);
      complete(1);
    });
    child.on("close", (code) => complete(code ?? 1, result));
  }

  function finishJob(id: number, code: number) {
    const run = runs.get(id);
    const rule = ruleRuns.get(id);
    if (!run || !rule) return;
    const conclusion = rule.attempt?.cancelled ? "cancelled" : code === 0 ? "success" : "failure";
    rule.attempt = undefined;
    if (run.status !== "completed") Object.assign(run, { status: "completed", conclusion });
    console.log(`${new Date().toISOString()} run ${id} ${run.conclusion} (exit ${code})`);
    void webhook("workflow_run", {
      installation: { id: rule.installation.id }, repository: repositoryJson(rule.installation, rule.repository), sender: sender(rule.actor),
      action: "completed", workflow_run: { id, path: BUILD_WORKFLOW, run_attempt: run.run_attempt ?? 1, status: run.status, conclusion: run.conclusion },
    }).catch((error: unknown) => console.log(`${new Date().toISOString()} run ${id}: workflow_run webhook failed: ${String(error)}`));
  }

  function jobToken(id: number, audience: string) {
    const run = runs.get(id);
    const rule = ruleRuns.get(id);
    if (!run || !rule) return undefined;
    const { installation: i, repository: r } = rule;
    const ref = `refs/heads/${run.head_branch ?? r.default_branch}`;
    return idToken({
      aud: audience, repository_id: r.id, run_id: id, event_name: run.event,
      job_workflow_ref: `getployz/build/.github/workflows/build.yml@${GITHUB_BUILDER_COMMIT}`,
      claims: {
        jti: randomUUID(), repository_owner_id: String(i.account.id), repository: fullName(i, r), ref, ref_type: "branch",
        sha: run.head_sha, workflow_ref: `${fullName(i, r)}/${BUILD_WORKFLOW}@${ref}`, job_workflow_sha: GITHUB_BUILDER_COMMIT,
        runner_environment: "github-hosted", run_attempt: String(run.run_attempt ?? 1), actor_id: String(rule.actor.id), actor: rule.actor.login,
      },
    });
  }

  async function sendWebhook(input: WebhookInput) {
    const target = fixture.installations.find((i) => i.id === input.installation);
    const from = user(input.sender) ?? user(target?.users[0]);
    if (!target || !from) return { status: 400, body: "Unknown installation or sender." };
    if (input.event === "installation") {
      if (input.action === "deleted") removedInstallations.add(target.id);
      if (input.action === "created") removedInstallations.delete(target.id);
      if (input.action === "suspend") suspended.set(target.id, from);
      if (input.action === "unsuspend") suspended.delete(target.id);
      return webhook("installation", {
        action: input.action, sender: sender(from),
        installation: installationJson(target), repositories: listed(target).map((r) => repositoryJson(target, r)),
      });
    }
    if (input.event === "installation_repositories" && (input.action === "added" || input.action === "removed")) {
      const changed = target.repositories.filter((r) => input.repositories?.includes(fullName(target, r)));
      for (const r of changed) {
        if (input.action === "added") hidden.delete(r.id);
        else hidden.add(r.id);
      }
      const repositories = changed.map((r) => ({
        id: r.id, node_id: `R_${r.id}`, name: r.name, full_name: fullName(target, r), private: r.private,
      }));
      return webhook("installation_repositories", {
        action: input.action, sender: sender(from), installation: installationJson(target), repository_selection: "selected",
        repositories_added: input.action === "added" ? repositories : [], repositories_removed: input.action === "removed" ? repositories : [],
      });
    }
    if (input.event === "pull_request" || input.event === "push" || input.event === "check_suite" || input.event === "workflow_run") {
      const r = target.repositories.find((candidate) => fullName(target, candidate) === input.repository);
      if (!r) return { status: 400, body: "Unknown repository for this installation." };
      return repositoryWebhook(input, target, r, from);
    }
    return { status: 400, body: "event must be installation, installation_repositories, pull_request, push, check_suite or workflow_run." };
  }

  async function repositoryWebhook(input: WebhookInput, i: Installation, r: Repository, from: User) {
    const common = { installation: { id: i.id }, repository: repositoryJson(i, r), sender: sender(from) };
    const now = new Date().toISOString();
    if (input.event === "push") {
      const branch = /^refs\/heads\/(.+)$/.exec(input.ref ?? "")?.[1];
      if (branch === undefined) return { status: 400, body: "ref must be refs/heads/<branch>." };
      if (input.files !== undefined) {
        if (r.cloneableCommits) return { status: 400, body: "files needs a repository without cloneableCommits." };
        r.files = { ...r.files, ...input.files };
      }
      const before = r.cloneableCommits && r.branches.includes(branch) ? commitSha(i, r, branch) : undefined;
      const after = before === undefined ? commitSha(i, r, branch) : pushCommit(r, branch);
      // GitHub starts the rule's workflow on the push itself, racing the push's webhook to Cloud.
      const started = ruleWorkflow(r) ? startRun(i, r, { branch, head: after, commit: after, event: "push", actor: from }) : null;
      const pushed = await webhook("push", {
        ...common, ref: input.ref, before: before ?? sha1("before", after), after, created: false, deleted: false, forced: false,
        pusher: { name: from.login, email: from.email },
      });
      return started === null ? pushed : { status: pushed.status, body: `push ${branch} ${after} started run ${started}: ${pushed.body}` };
    }
    if (input.event === "workflow_run") {
      const id = Number(input.run_id);
      const run = runs.get(id);
      if (!run || run.repository !== fullName(i, r)) return { status: 400, body: "Unknown run for this repository." };
      if (input.action === "completed") Object.assign(run, { status: "completed", conclusion: input.conclusion ?? "success" });
      return webhook("workflow_run", {
        ...common, action: input.action, workflow_run: { id, path: BUILD_WORKFLOW, run_attempt: run.run_attempt ?? 1, status: run.status, conclusion: run.conclusion },
      });
    }
    if (input.event === "check_suite") {
      const completed = input.action === "completed";
      const suite = {
        id: checkSuiteId++, head_branch: r.default_branch, head_sha: input.head_sha ?? commitSha(i, r, r.default_branch),
        status: completed ? "completed" : "queued", conclusion: completed ? input.conclusion ?? "success" : null,
        updated_at: now, app: GITHUB_ACTIONS_APP,
      };
      checkSuites.set(suite.id, { repositoryId: r.id, suite });
      return webhook("check_suite", { ...common, action: input.action, check_suite: suite });
    }
    if (typeof input.number !== "number") return { status: 400, body: "number is required." };
    const before = pulls.get(pullKey(r, input.number))
      ?? pullRequest(i, r, { number: input.number, author: from.login, head_branch: input.head_branch ?? `pr-${input.number}` });
    const headBranch = input.head_branch ?? before.head_branch;
    const p: PullRequest = {
      ...before, head_branch: headBranch, base_branch: input.target_branch ?? before.base_branch, updated_at: now,
      head_sha: headBranch === before.head_branch ? before.head_sha : commitSha(i, r, headBranch),
    };
    if (input.action === "synchronize") Object.assign(p, { head_sha: sha1("synchronize", p.head_sha), commits: p.commits + 1 });
    if (input.action === "opened" || input.action === "reopened") p.state = "open";
    const baseBefore = commitSha(i, r, p.base_branch);
    // A pull request merges once; closing it again changes nothing on its base branch.
    const merging = input.action === "closed" && (input.merged ?? false) && !before.merged;
    if (input.action === "closed" && !before.merged) {
      Object.assign(p, { state: "closed", merged: merging, merge_commit_sha: merging ? sha1("merge", p.head_sha, baseBefore) : null });
    }
    if (merging && p.merge_commit_sha) {
      merges.set(`${r.id}:${p.base_branch}`, p.merge_commit_sha);
      // Open pull requests from the branch the merge moved now head at the merge commit, as on GitHub.
      for (const [key, open] of pulls) {
        if (key.startsWith(`${r.id}#`) && open.state === "open" && open.head_branch === p.base_branch) open.head_sha = p.merge_commit_sha;
      }
    }
    pulls.set(pullKey(r, p.number), p);
    const changes = p.base_branch === before.base_branch
      ? {}
      : { base: { ref: { from: before.base_branch }, sha: { from: commitSha(i, r, before.base_branch) } } };
    const closed = await webhook("pull_request", {
      ...common, action: input.action, number: p.number, pull_request: pullJson(i, r, p),
      ...(input.action === "edited" ? { changes } : {}),
    });
    if (!merging || !p.merge_commit_sha || closed.status >= 300) return closed;
    // GitHub follows a merge with the push of its merge commit to the base branch, which merge-triggered deploys need.
    const pushed = await webhook("push", {
      ...common, ref: `refs/heads/${p.base_branch}`, before: baseBefore, after: p.merge_commit_sha,
      created: false, deleted: false, forced: false, pusher: { name: from.login, email: from.email },
    });
    return { status: pushed.status, body: `pull_request: ${closed.body}\npush ${p.base_branch} ${p.merge_commit_sha}: ${pushed.body}` };
  }

  type TokenInput = {
    aud?: string; repository_id?: number | string; run_id?: number | string; job_workflow_ref?: string;
    event_name?: string; expiresInSeconds?: number; claims?: Record<string, string>;
  };
  function idToken(input: TokenInput) {
    const now = Math.floor(Date.now() / 1000);
    const part = (value: object) => Buffer.from(JSON.stringify(value)).toString("base64url");
    const unsigned = `${part({ alg: "RS256", typ: "JWT", kid: jwk.kid })}.${part({
      iss: origin, aud: input.aud, iat: now, nbf: now, exp: now + (input.expiresInSeconds ?? 300),
      repository_id: String(input.repository_id), run_id: String(input.run_id), job_workflow_ref: input.job_workflow_ref,
      event_name: input.event_name ?? "workflow_dispatch", run_attempt: "1", ...input.claims,
    })}`;
    return `${unsigned}.${sign("RSA-SHA256", Buffer.from(unsigned), signingKey.privateKey).toString("base64url")}`;
  }

  function page(title: string, links: Array<{ href: string; label: string }>, script = "") {
    const items = links.map((l) => `<li><a href="${l.href.replaceAll("&", "&amp;")}">${l.label}</a></li>`).join("");
    return `<!doctype html><meta charset="utf-8"><title>${title}</title><body style="font-family:system-ui;margin:3rem">`
      + `<h1>${title}</h1><ul>${items}</ul><script>${script}</script></body>`;
  }

  function tarball(prefix: string, files: Record<string, string>) {
    const blocks: Buffer[] = [];
    const entry = (name: string, body: Buffer, type: "0" | "5") => {
      const header = Buffer.alloc(512);
      header.write(name, 0, 100);
      header.write(type === "5" ? "0000755\0" : "0000644\0", 100);
      header.write("0000000\0", 108);
      header.write("0000000\0", 116);
      header.write(`${body.length.toString(8).padStart(11, "0")}\0`, 124);
      header.write(`${Math.floor(Date.parse("2026-10-01") / 1000).toString(8).padStart(11, "0")}\0`, 136);
      header.write("        ", 148);
      header.write(type, 156);
      header.write("ustar\0", 257);
      header.write("00", 263);
      header.write(`${header.reduce((sum, byte) => sum + byte, 0).toString(8).padStart(6, "0")}\0 `, 148);
      blocks.push(header, body, Buffer.alloc((512 - (body.length % 512)) % 512));
    };
    const directories = new Set([`${prefix}/`]);
    for (const path of Object.keys(files)) {
      const parts = path.split("/");
      for (let n = 1; n < parts.length; n++) directories.add(`${prefix}/${parts.slice(0, n).join("/")}/`);
    }
    for (const directory of [...directories].sort()) entry(directory, Buffer.alloc(0), "5");
    for (const [path, content] of Object.entries(files)) entry(`${prefix}/${path}`, Buffer.from(content), "0");
    return gzipSync(Buffer.concat([...blocks, Buffer.alloc(1024)]));
  }

  type Reply = { status: number; json?: unknown; html?: string; body?: Buffer | string; type?: string; location?: string };
  const notFound: Reply = { status: 404, json: { message: "Not Found", documentation_url: "https://docs.github.com/rest" } };
  const pullReply = (i: Installation, r: Repository, number: number): Reply => {
    const p = pulls.get(pullKey(r, number));
    return p ? { status: 200, json: pullJson(i, r, p) } : notFound;
  };

  /** A repository's routes, reached by name under /repos or by id under /repositories. */
  function repositoryRoute(
    found: { installation: Installation; repository: Repository }, rest: string, url: URL, method: string, body: string, accept: string,
  ): Reply {
    const { installation: i, repository: r } = found;
    let n: RegExpExecArray | null;
    if (rest === "") return { status: 200, json: repositoryJson(i, r) };
    if (rest === "/branches") {
      const branches = url.searchParams.get("page") === "1" || !url.searchParams.has("page") ? r.branches : [];
      return { status: 200, json: branches.map((b) => ({ name: b, commit: { sha: commitSha(i, r, b) }, protected: false })) };
    }
    if ((n = /^\/git\/ref\/heads\/(.+)$/.exec(rest))) {
      const branch = r.branches.find((b) => b === n?.[1]);
      if (!branch) return notFound;
      return { status: 200, json: { ref: `refs/heads/${branch}`, object: { type: "commit", sha: commitSha(i, r, branch) } } };
    }
    if (rest === "/commits") {
      const branch = url.searchParams.get("sha") ?? r.default_branch;
      if (!shaOrBranchHead(i, r, branch)) return notFound;
      return { status: 200, json: history(i, r, branch).map(commitJson) };
    }
    if ((n = /^\/commits\/(.+)$/.exec(rest))) {
      const ref = n[1] ?? "";
      // A short SHA names a commit of some branch's history, as GitHub resolves one; several or none is a 422.
      const matches = /^[0-9a-f]{4,39}$/.test(ref) ? [...new Set(r.branches.flatMap((b) => history(i, r, b)).filter((c) => c.sha.startsWith(ref)).map((c) => c.sha))] : [];
      if (/^[0-9a-f]{4,39}$/.test(ref) && matches.length !== 1) return { status: 422, json: { message: `No commit found for SHA: ${ref}` } };
      const sha = matches[0] ?? shaOrBranchHead(i, r, ref);
      if (!sha) return notFound;
      const listed = r.branches.flatMap((b) => history(i, r, b)).find((c) => c.sha === sha);
      return { status: 200, json: commitJson(listed ?? { sha, message: "Fake commit", at: FAKE_EPOCH }) };
    }
    if ((n = /^\/git\/trees\/([0-9a-f]{40})$/.exec(rest))) {
      const directories = new Set(Object.keys(r.files).flatMap((p) => p.split("/").slice(0, -1).map((_, k, parts) => parts.slice(0, k + 1).join("/"))));
      const tree = [
        ...[...directories].map((p) => ({ path: p, mode: "040000", type: "tree", sha: sha1("dir", p) })),
        ...Object.entries(r.files).map(([p, content]) => ({ path: p, mode: "100644", type: "blob", sha: sha1("blob", content), size: content.length })),
      ];
      return { status: 200, json: { sha: n[1], truncated: false, tree } };
    }
    if ((n = /^\/contents(?:\/(.*))?$/.exec(rest))) {
      const want = n[1] ?? "";
      if (!shaOrBranchHead(i, r, url.searchParams.get("ref") ?? r.default_branch)) return notFound;
      const content = r.files[want];
      if (content !== undefined && accept === "application/vnd.github.raw") return { status: 200, body: content, type: "text/plain; charset=utf-8" };
      if (content !== undefined) {
        return { status: 200, json: { type: "file", path: want, name: want.split("/").at(-1), size: content.length, encoding: "base64", content: Buffer.from(content).toString("base64") } };
      }
      const prefix = want === "" ? "" : `${want}/`;
      const children = [...new Set(Object.keys(r.files).filter((p) => p.startsWith(prefix)).map((p) => p.slice(prefix.length).split("/")[0] ?? ""))];
      if (children.length === 0) return notFound;
      return { status: 200, json: children.map((c) => ({ path: `${prefix}${c}`, name: c, type: r.files[`${prefix}${c}`] === undefined ? "dir" : "file" })) };
    }
    if ((n = /^\/compare\/([0-9a-f]{40})\.\.\.([0-9a-f]{40})$/.exec(rest))) {
      const identical = n[1] === n[2];
      const commit = (sha: string, message: string, hoursAgo: number) =>
        ({ sha, commit: { message, committer: { date: new Date(Date.now() - hoursAgo * 3_600_000).toISOString() } } });
      const ahead = identical ? [] : [
        commit(sha1("between", `${n[1]}1`), "Bump dependencies", 5),
        commit(sha1("between", `${n[1]}2`), "Fix flaky test", 3),
        commit(n[2] ?? "", "Add rate limits", 2),
      ];
      return { status: 200, json: {
        status: identical ? "identical" : "ahead", ahead_by: ahead.length, behind_by: 0,
        base_commit: commit(n[1] ?? "", "Fix login redirect", 26), commits: ahead,
        files: identical ? [] : Object.keys(r.files).map((filename) => ({ filename })),
      } };
    }
    if ((n = /^\/pulls\/(\d+)$/.exec(rest))) return pullReply(i, r, Number(n[1]));
    if ((n = /^\/check-suites\/(\d+)$/.exec(rest))) {
      const recorded = checkSuites.get(Number(n[1]));
      return recorded?.repositoryId === r.id ? { status: 200, json: recorded.suite } : notFound;
    }
    if ((n = /^\/actions\/workflows\/ployz-build\.yml(\/dispatches|\/runs)?$/.exec(rest))) {
      if (r.files[BUILD_WORKFLOW] === undefined) return notFound;
      if (!n[1]) return { status: 200, json: { id: r.id, name: "Ployz build", path: BUILD_WORKFLOW, state: "active" } };
      if (n[1] === "/runs") {
        const listed = [...runs].filter(([, run]) => run.repository === fullName(i, r)
          && [["head_sha", run.head_sha], ["event", run.event]].every(([name, value]) => (url.searchParams.get(name ?? "") ?? value) === value));
        return { status: 200, json: { total_count: listed.length, workflow_runs: listed.reverse().map(([id, run]) => ({
          id, path: BUILD_WORKFLOW, html_url: `${origin}/${fullName(i, r)}/actions/runs/${id}`, ...run,
        })) } };
      }
      if (method !== "POST") return notFound;
      const dispatch = JSON.parse(body || "{}") as { ref?: string; inputs?: { commit?: string } };
      const branch = dispatch.ref?.replace(/^refs\/heads\//, "") ?? r.default_branch;
      const head = shaOrBranchHead(i, r, branch);
      if (!head) return { status: 422, json: { message: `No ref found for: ${branch}` } };
      if (ruleWorkflow(r)) {
        const id = startRun(i, r, { branch, head, commit: dispatch.inputs?.commit || head, event: "workflow_dispatch", actor: user(i.users[0]) ?? fixture.users[0]! });
        return { status: 200, json: { workflow_run_id: id, run_url: `${origin}/repos/${fullName(i, r)}/actions/runs/${id}`, html_url: `${origin}/${fullName(i, r)}/actions/runs/${id}` } };
      }
      const id = runId++;
      runs.set(id, { repository: fullName(i, r), head_sha: head, event: "workflow_dispatch", status: "in_progress", conclusion: null });
      return { status: 200, json: { workflow_run_id: id, run_url: `${origin}/repos/${fullName(i, r)}/actions/runs/${id}`, html_url: `${origin}/${fullName(i, r)}/actions/runs/${id}` } };
    }
    if ((n = /^\/actions\/runs\/(\d+)(\/cancel|\/rerun)?$/.exec(rest))) {
      const id = Number(n[1]);
      const recorded = runs.get(id);
      if (recorded?.repository !== fullName(i, r)) return notFound;
      if (!n[2]) return { status: 200, json: { id, path: BUILD_WORKFLOW, html_url: `${origin}/${fullName(i, r)}/actions/runs/${id}`, ...recorded } };
      if (method !== "POST") return notFound;
      if (n[2] === "/rerun") {
        if (recorded.status !== "completed") return { status: 403, json: { message: "This workflow run is not completed." } };
        Object.assign(recorded, { status: "in_progress", conclusion: null, run_attempt: (recorded.run_attempt ?? 1) + 1 });
        runJob(id);
        return { status: 201, json: {} };
      }
      if (recorded.status === "completed") return { status: 409, json: { message: "Cannot cancel a workflow run that is completed." } };
      const attempt = ruleRuns.get(id)?.attempt;
      if (attempt?.runner) {
        attempt.cancelled = true;
        attempt.runner.kill("SIGTERM");
      } else Object.assign(recorded, { status: "completed", conclusion: "cancelled" });
      return { status: 202, json: {} };
    }
    if ((n = /^\/tarball\/([0-9a-f]{40})$/.exec(rest))) {
      if (!shaOrBranchHead(i, r, n[1] ?? "")) return notFound;
      return { status: 302, location: `${origin}/${fullName(i, r)}/legacy.tar.gz/${n[1]}` };
    }
    return notFound;
  }

  async function route(request: IncomingMessage, body: string): Promise<Reply> {
    const url = new URL(request.url ?? "/", origin);
    const method = request.method ?? "GET";
    const segments = url.pathname.split("/").slice(1).map(decodeURIComponent);
    const path = `/${segments.join("/")}`;
    const who = caller(request);
    let m: RegExpExecArray | null;
    if (who.installationId !== undefined && suspended.has(who.installationId)) return SUSPENDED;

    if (method === "POST" && path === "/_fake/webhook") {
      const result = await sendWebhook(JSON.parse(body || "{}"));
      return { status: result.status, body: result.body, type: "text/plain" };
    }
    if (method === "POST" && path === "/_fake/oidc") {
      const input = JSON.parse(body || "{}") as TokenInput;
      if (input.aud === undefined || input.job_workflow_ref === undefined || input.repository_id === undefined || input.run_id === undefined) {
        return { status: 400, body: "aud, repository_id, run_id and job_workflow_ref are required.", type: "text/plain" };
      }
      return { status: 200, json: { token: idToken(input) } };
    }
    if (method === "GET" && path === "/_fake/actions/token") {
      const id = Number(url.searchParams.get("run_id"));
      const audience = url.searchParams.get("audience");
      const bearer = /^(?:Bearer|bearer) (.+)$/.exec(request.headers.authorization ?? "")?.[1];
      const live = runs.get(id)?.status === "in_progress" && bearer !== undefined && bearer === ruleRuns.get(id)?.attempt?.secret
        && !ruleRuns.get(id)?.attempt?.cancelled;
      const value = live && audience ? jobToken(id, audience) : undefined;
      return value === undefined ? { status: 401, json: { message: "Bad credentials" } } : { status: 200, json: { value } };
    }
    if (method === "POST" && path === "/_fake/run") {
      const input = JSON.parse(body || "{}") as { repository?: string; run_id?: number; status?: string };
      const target = runs.get(Number(input.run_id));
      if (!target || target.repository !== input.repository || (input.status !== "completed" && input.status !== "in_progress")) {
        return { status: 400, body: "Unknown run for this repository, or status is not completed or in_progress.", type: "text/plain" };
      }
      Object.assign(target, { status: input.status, conclusion: input.status === "completed" ? "success" : null });
      return { status: 200, json: { id: Number(input.run_id), ...target } };
    }
    if (path === "/.well-known/jwks") return { status: 200, json: { keys: [jwk] } };
    if (path === "/.well-known/openid-configuration") {
      return { status: 200, json: { issuer: origin, jwks_uri: `${origin}/.well-known/jwks`, id_token_signing_alg_values_supported: ["RS256"] } };
    }

    if ((m = /^\/app\/installations\/(\d+)(\/access_tokens)?$/.exec(path))) {
      const i = installation(Number(m[1]));
      if (!i) return notFound;
      if (!m[2]) return { status: 200, json: installationJson(i) };
      if (suspended.has(i.id)) return SUSPENDED;
      const accepted: Record<string, string> = installationJson(i).permissions;
      // GitHub answers with what the token can do: the permissions the request named, or all the installation's.
      const { permissions: requested, repository_ids: repositoryIds } = JSON.parse(body || "{}") as { permissions?: Record<string, string>; repository_ids?: number[] };
      const beyond = Object.entries(requested ?? {}).some(([name, level]) => accepted[name] !== level && !(level === "read" && accepted[name] === "write"));
      if (beyond) return { status: 422, json: { message: "The permissions requested are not granted to this installation." } };
      if (repositoryIds?.some((id) => !listed(i).some((r) => r.id === id))) {
        return { status: 422, json: { message: "There is at least one repository that does not exist or is not accessible to the parent installation." } };
      }
      const minted = token("ghs");
      if (repositoryIds !== undefined) tokenRepositories.set(minted, repositoryIds);
      installationTokens.set(minted, i.id);
      tokenPermissions.set(minted, requested ?? accepted);
      return { status: 201, json: { token: minted, expires_at: new Date(Date.now() + 3600_000).toISOString(), permissions: requested ?? accepted } };
    }
    if (path === "/installation/repositories") {
      const i = who.installationId === undefined ? undefined : installation(who.installationId);
      if (!i) return { status: 401, json: { message: "Bad credentials" } };
      const perPage = Number(url.searchParams.get("per_page") ?? 30);
      const start = (Number(url.searchParams.get("page") ?? 1) - 1) * perPage;
      const repositories = listed(i);
      return { status: 200, json: { total_count: repositories.length, repositories: repositories.slice(start, start + perPage).map((r) => repositoryJson(i, r)) } };
    }

    if (path === "/login/oauth/authorize") {
      const back = (u: User) => {
        const code = token("code");
        codes.set(code, u);
        const target = new URL(url.searchParams.get("redirect_uri") ?? `${cloud}/`);
        target.searchParams.set("code", code);
        const state = url.searchParams.get("state");
        if (state !== null) target.searchParams.set("state", state);
        return target.toString();
      };
      const chosen = user(url.searchParams.get("login") ?? undefined);
      if (chosen) return { status: 302, location: back(chosen) };
      return { status: 200, html: page("Authorize Ployz", fixture.users.map((u) => {
        const next = new URL(url);
        next.searchParams.set("login", u.login);
        return { href: next.toString(), label: `Continue as ${u.login}` };
      })) };
    }
    if (method === "POST" && path === "/login/oauth/access_token") {
      const form = (request.headers["content-type"] ?? "").includes("json")
        ? new URLSearchParams(JSON.parse(body || "{}")) : new URLSearchParams(body);
      const code = form.get("code") ?? url.searchParams.get("code") ?? "";
      const u = codes.get(code);
      codes.delete(code);
      const answer = u ? (() => {
        const minted = token("ghu");
        userTokens.set(minted, u);
        return { access_token: minted, token_type: "bearer", scope: "" };
      })() : { error: "bad_verification_code", error_description: "The code passed is incorrect or expired." };
      return (request.headers.accept ?? "").includes("json")
        ? { status: 200, json: answer }
        : { status: 200, body: new URLSearchParams(answer).toString(), type: "application/x-www-form-urlencoded" };
    }
    if (path === "/user" || path.startsWith("/user/")) {
      const u = who.user;
      if (!u) return { status: 401, json: { message: "Requires authentication" } };
      const mine = fixture.installations.filter((i) => installation(i.id) && i.users.includes(u.login));
      if (path === "/user") return { status: 200, json: { id: u.id, login: u.login, name: u.name, email: u.email, avatar_url: `${origin}/${u.login}.png`, type: "User" } };
      if (path === "/user/installations") {
        const perPage = Number(url.searchParams.get("per_page") ?? 30);
        const page = Number(url.searchParams.get("page") ?? 1);
        const slice = mine.slice((page - 1) * perPage, page * perPage);
        return { status: 200, json: { total_count: mine.length, installations: slice.map(installationJson) } };
      }
      if ((m = /^\/user\/memberships\/orgs\/([^/]+)$/.exec(path))) {
        const org = m[1] ?? "";
        const owns = fixture.installations.some((i) => i.account.type === "Organization" && i.account.login === org && i.admins?.includes(u.login));
        return owns ? { status: 200, json: { state: "active", role: "admin", organization: { login: org } } } : notFound;
      }
      if ((m = /^\/user\/installations\/(\d+)\/repositories$/.exec(path))) {
        const i = mine.find((candidate) => candidate.id === Number(m?.[1]));
        if (!i) return notFound;
        return { status: 200, json: { total_count: listed(i).length, repositories: listed(i).map((r) => repositoryJson(i, r)) } };
      }
      return notFound;
    }

    if ((m = /^\/apps\/([^/]+)\/installations\/new$/.exec(path))) {
      const state = url.searchParams.get("state");
      return { status: 200, html: page(`Install ${m[1]}`, fixture.installations.map((i) => {
        const next = new URL("/_fake/install", origin);
        next.searchParams.set("installation_id", String(i.id));
        if (state !== null) next.searchParams.set("state", state);
        return { href: next.toString(), label: `Install on ${i.account.login} as ${i.users[0]}` };
      })) };
    }
    if (path === "/_fake/install") {
      const id = Number(url.searchParams.get("installation_id"));
      const target = fixture.installations.find((i) => i.id === id);
      const from = user(url.searchParams.get("login") ?? target?.users[0]);
      if (!target || !from) return notFound;
      const setupAction = url.searchParams.get("setup_action") === "update" ? "update" : "install";
      const deliver = () => sendWebhook({ event: "installation", action: "created", installation: id, sender: from.login });
      let delivered: { status: number } | undefined;
      if (setupAction === "install" && url.searchParams.get("order") === "callback-first") {
        setTimeout(() => void deliver().catch((error: unknown) => console.log(`${new Date().toISOString()} deferred installation webhook failed: ${String(error)}`)), 700);
      }
      else if (setupAction === "install") delivered = await deliver();
      const { callbackPath } = fixture.app.afterInstall;
      if (callbackPath === null) {
        return { status: 200, html: page(`Installed on ${target.account.login} (Cloud answered ${delivered?.status ?? "nothing yet"})`, [], "setTimeout(() => window.close(), 800)") };
      }
      const code = token("code");
      codes.set(code, from);
      const back = new URL(callbackPath, cloud);
      back.searchParams.set("code", code);
      back.searchParams.set("installation_id", String(id));
      back.searchParams.set("setup_action", setupAction);
      const state = url.searchParams.get("state");
      if (state !== null) back.searchParams.set("state", state);
      return { status: 302, location: back.toString() };
    }

    if ((m = /^\/repositories\/(\d+)(\/.*)?$/.exec(path))) {
      const found = located.find(({ installation: i, repository: r }) => r.id === Number(m?.[1]) && readable(who, i, r));
      if (!found) return notFound;
      const rest = m[2] ?? "";
      if (mayNotRead(who, found.repository, rest, method)) return FORBIDDEN;
      if (rest === "") return { status: 200, json: repositoryJson(found.installation, found.repository) };
      const checked = checkRunRoute(who, found.repository, rest, url, method, body);
      if (checked) return checked;
      let c: RegExpExecArray | null;
      // A user of the installation reads its repositories; an admin administers them; anyone else reads nothing.
      if ((c = /^\/collaborators\/([^/]+)\/permission$/.exec(rest))) {
        const login = decodeURIComponent(c[1] ?? "");
        const i = found.installation;
        const permission = i.admins?.includes(login) ? "admin" : i.users?.includes(login) ? "read" : "none";
        return { status: 200, json: { permission, user: { login } } };
      }
      if ((c = /^\/issues\/(\d+)\/comments$/.exec(rest))) return pullComments(who, found.repository, Number(c[1]), method, body);
      if ((c = /^\/issues\/comments\/(\d+)$/.exec(rest))) return editComment(who, found.repository, Number(c[1]), method, body);
      return repositoryRoute(found, rest, url, method, body, request.headers.accept ?? "");
    }
    if ((m = /^\/repos\/([^/]+)\/([^/]+)(\/.*)?$/.exec(path))) {
      const found = byName(who, m[1] ?? "", m[2] ?? "");
      if (!found) return notFound;
      if (mayNotRead(who, found.repository, m[3] ?? "", method)) return FORBIDDEN;
      return repositoryRoute(found, m[3] ?? "", url, method, body, request.headers.accept ?? "");
    }
    if ((m = /^\/([^/]+)\/([^/]+)\/pull\/(\d+)$/.exec(path))) {
      const found = located.find(({ installation: i, repository: r }) => i.account.login === m?.[1] && r.name === m[2]);
      const p = found && pulls.get(pullKey(found.repository, Number(m[3])));
      if (!found || !p) return notFound;
      return { status: 200, html: pullPage(found.installation, found.repository, p) };
    }
    if ((m = /^\/([^/]+)\/([^/]+)\/legacy\.tar\.gz\/([0-9a-f]{40})$/.exec(path))) {
      const sha = m[3] ?? "";
      const found = located.find(({ installation: i, repository: r }) =>
        i.account.login === m?.[1] && r.name === m[2] && (!r.private || granted(i, r)) && shaOrBranchHead(i, r, sha));
      if (!found) return notFound;
      const prefix = `${found.installation.account.login}-${found.repository.name}-${sha.slice(0, 7)}`;
      return { status: 200, body: tarball(prefix, found.repository.files), type: "application/x-gzip" };
    }
    return notFound;
  }

  const server = createServer((request, response: ServerResponse) => {
    const chunks: Buffer[] = [];
    request.on("data", (chunk: Buffer) => chunks.push(chunk));
    request.on("end", () => {
      void route(request, Buffer.concat(chunks).toString("utf8")).catch((error: unknown): Reply => ({
        status: 500, body: String(error), type: "text/plain",
      })).then((reply) => {
        console.log(`${new Date().toISOString()} ${request.method} ${request.url} ${reply.status}`);
        const headers: Record<string, string> = {};
        if (reply.location) headers["location"] = reply.location;
        if (reply.json !== undefined) {
          response.writeHead(reply.status, { ...headers, "content-type": "application/json; charset=utf-8" });
          response.end(JSON.stringify(reply.json));
        } else if (reply.html !== undefined) {
          response.writeHead(reply.status, { ...headers, "content-type": "text/html; charset=utf-8" });
          response.end(reply.html);
        } else {
          response.writeHead(reply.status, reply.type ? { ...headers, "content-type": reply.type } : headers);
          response.end(reply.body ?? "");
        }
      });
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (address === null || typeof address === "string") throw new Error("fake GitHub has no port");
  origin = `http://127.0.0.1:${address.port}`;
  console.log(`VERIFY_FAKE_GITHUB ${origin}`);
  await new Promise<never>(() => {});
}
