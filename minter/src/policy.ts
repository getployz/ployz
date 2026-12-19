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
 * The permissions to send GitHub for a Cloud token request, or the reason it is refused. No permissions means the
 * whole read set, sent explicitly so GitHub never falls back to everything the installation accepted.
 */
export function readTokenPermissions(asked: Readonly<Record<string, unknown>> | undefined):
  { ok: true; permissions: ReadPermissions } | { ok: false; reason: string } {
  if (asked === undefined) return { ok: true, permissions: { ...READ_SET } };
  const entries = Object.entries(asked);
  if (entries.length === 0) return { ok: false, reason: "permissions is empty" };
  const permissions: ReadPermissions = {};
  for (const [name, level] of entries) {
    if (!Object.hasOwn(READ_SET, name)) return { ok: false, reason: `permission ${name} is outside the read set` };
    if (level !== "read") return { ok: false, reason: `permission ${name} must be read` };
    permissions[name as ReadPermission] = "read";
  }
  return { ok: true, permissions };
}
