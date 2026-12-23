/**
 * The only permissions Cloud may hold in a token. A request outside them is refused, never trimmed: Cloud's code
 * never asks for more, so a request that does is the signal worth an alarm.
 */
export const READ_SET = { contents: "read", metadata: "read", pull_requests: "read", checks: "read" } as const;

export type ReadPermission = keyof typeof READ_SET;
export type ReadPermissions = Partial<Record<ReadPermission, "read">>;

/** Copied from `PR_CHECK_NAME` in `dashboard/src/modules/config-store/store-pull-requests.ts`, never imported. */
export const PLOYZ_CHECK_NAMES: ReadonlySet<string> = new Set(["Ployz · ready to merge"]);

/**
 * The first line of the App's one comment on a pull request, which the minter writes itself, so the comment route
 * finds that comment again and never touches another. Copied from `PREVIEW_COMMENT_MARKER` in
 * `dashboard/src/modules/github/github-authority.server.ts`, never imported.
 */
export const PREVIEW_COMMENT_MARKER = "<!-- ployz-preview -->";

/** What Cloud may write after the marker: one line, so a comment holds a link or two and never a page. */
export const PREVIEW_COMMENT_LINE = /^[^\r\n\u2028\u2029]+$/;
export const PREVIEW_COMMENT_MAX = 2000;

/**
 * How many repositories one minter process gives Cloud code-reading tokens for in an hour, which is how long a token
 * lives. Cloud asks for one when an automatic deploy rule covers a push, or when someone reads a repository from the
 * CLI. A busy customer can reach `alarm`, so it only asks for a look. `refuse` is far past real use, and one
 * installation's is a tenth of the overall one, so no installation can use up everyone's.
 */
export const READ_LIMITS = {
  windowMs: 60 * 60_000,
  perInstallation: { alarm: 30, refuse: 100 },
  overall: { alarm: 150, refuse: 1000 },
} as const;

/**
 * What to ask GitHub for a Cloud token request, or the reason it is refused. A token that reads past `metadata`
 * reaches code, a pull request's diff included, so it covers exactly one repository. `metadata` alone may cover the
 * whole installation, which is how Cloud lists what an installation grants. No permissions means the whole read set.
 */
export type ReadTokenDecision =
  | { ok: true; permissions: ReadPermissions; repositoryIds: readonly number[] | undefined; reads: "metadata" }
  | { ok: true; permissions: ReadPermissions; repositoryIds: readonly [number]; reads: "code" }
  | { ok: false; reason: string };

export function decideReadToken(asked: Readonly<Record<string, unknown>> | undefined, repositoryIds: readonly number[] | undefined): ReadTokenDecision {
  const entries = Object.entries(asked ?? READ_SET);
  if (entries.length === 0) return { ok: false, reason: "permissions is empty" };
  const permissions: ReadPermissions = {};
  for (const [name, level] of entries) {
    if (!Object.hasOwn(READ_SET, name)) return { ok: false, reason: `permission ${name} is outside the read set` };
    if (level !== "read") return { ok: false, reason: `permission ${name} must be read` };
    permissions[name as ReadPermission] = "read";
  }
  if (Object.keys(permissions).every((name) => name === "metadata")) return { ok: true, permissions, repositoryIds, reads: "metadata" };
  const [repositoryId, ...more] = repositoryIds ?? [];
  if (repositoryId === undefined || more.length > 0) return { ok: false, reason: "a token that reads past metadata must name exactly one repository" };
  return { ok: true, permissions, repositoryIds: [repositoryId], reads: "code" };
}
