/** `ployz github tree` and `ployz github cat` over `/api/cli/github`, as the CLI's `handlers/github.rs` sends and reads them. */

/** A repository as `owner/name`. */
type RepositoryName = string;

export type GithubTreeQuery = {
  repository: RepositoryName;
  /** Only files under this directory. */
  path?: string;
  /** Branch, tag or commit; the default branch when omitted. */
  ref?: string;
  /** Only paths matching this glob, like `*.rs` or `src/**`. */
  match?: string;
};

export type GithubTreeView = {
  repository: RepositoryName;
  /** The ref read: the one asked for, or the default branch. */
  ref: string;
  paths: Array<string>;
  /** Whether GitHub or Cloud cut the listing short. */
  truncated: boolean;
};

export type GithubFileQuery = {
  repository: RepositoryName;
  path: string;
  /** Branch, tag or commit; the default branch when omitted. */
  ref?: string;
};

export type GithubFileView = {
  repository: RepositoryName;
  ref: string;
  path: string;
  /** Its size in bytes, as GitHub reports it. */
  size: number;
} & ({ content: string } | { note: string });
