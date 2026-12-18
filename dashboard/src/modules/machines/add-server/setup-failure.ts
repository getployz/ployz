import type { SetupReport } from "#/modules/machines/enrollment";

type FailedReport = Extract<SetupReport, { outcome: "failed" }>;

export const REPLACE_DOCKER = "replace_docker" as const;

export type SetupBlocker = { readonly code: string; readonly message: string; readonly summary?: string | null };

export type SetupFailure = {
  readonly at: string;
  readonly step: FailedReport["failedStep"];
  readonly headline?: string | null;
  readonly error: string;
  readonly blockers: readonly SetupBlocker[];
  readonly fix: typeof REPLACE_DOCKER | null;
  readonly fixNote?: string | null;
};

export function setupFailure(report: FailedReport, at: Date): SetupFailure {
  const fix = report.fix === REPLACE_DOCKER ? REPLACE_DOCKER : null;
  return {
    at: at.toISOString(),
    step: report.failedStep,
    headline: report.headline ?? null,
    error: report.error,
    blockers: report.blockers ?? [],
    fix,
    fixNote: fix === null ? null : report.fixNote ?? null,
  };
}

const LINE_MAX = 160;

const cut = (line: string) => line.length > LINE_MAX ? `${line.slice(0, LINE_MAX).trimEnd()}…` : line;

const firstClause = (message: string) => message.trim().split(/(?<=\S)[:;.](?:\s|$)/u, 1)[0] ?? "";

export type ShownFailure = {
  readonly headline: string;
  readonly summaries: readonly string[];
  readonly details: readonly string[];
  readonly runAgain: boolean;
};

export function shownFailure(failure: SetupFailure): ShownFailure {
  const [first = "", ...rest] = failure.error.trim().split("\n");
  const headline = failure.headline
    ?? (failure.blockers.length > 1 ? `${failure.blockers.length} things to fix before this server can join` : null);
  const summaries = failure.blockers.map((blocker) => cut(blocker.summary ?? firstClause(blocker.message)));
  const error = headline === null ? rest.join("\n").trim() : failure.error.trim();
  return {
    headline: cut(headline ?? first),
    summaries: summaries.length === 1 && headline === null && summaries[0] === cut(first) ? [] : summaries,
    details: failure.blockers.length > 0 ? failure.blockers.map((blocker) => blocker.message) : error === "" ? [] : [error],
    runAgain: failure.fix === null && failure.headline == null,
  };
}
