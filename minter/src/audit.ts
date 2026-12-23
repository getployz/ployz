/**
 * One line per request, in a log Cloud cannot reach. It records what was asked and what GitHub granted, never a
 * token, a code, a secret or a request header.
 */
export interface AuditLine {
  time: string;
  caller: string;
  route: string;
  outcome: "granted" | "refused" | "failed";
  reason?: string;
  /** `reads_high`: granted, with many repositories read this hour. `read_limit`: refused. The operator's alarms match it. */
  alarm?: "reads_high" | "read_limit";
  /** How many repositories this process gave code-reading tokens for within the hour, in all and in the installation. */
  repositories_read?: number;
  installation_repositories_read?: number;
  installation_id?: number;
  repository_ids?: number[];
  permissions_asked?: Record<string, unknown>;
  permissions_granted?: Record<string, string>;
  head_sha?: string;
  check_name?: string;
  pull_request?: number;
  comment_id?: number;
  github_status?: number;
  token_expires_at?: string;
  duration_ms?: number;
}

/** What a route adds to its request's line as it learns it. */
export type AuditFacts = Omit<Partial<AuditLine>, "time" | "caller" | "route" | "outcome" | "reason" | "duration_ms">;

export type AuditSink = (line: AuditLine) => void;

export const stdoutAudit: AuditSink = (line) => {
  process.stdout.write(`${JSON.stringify(line)}\n`);
};
