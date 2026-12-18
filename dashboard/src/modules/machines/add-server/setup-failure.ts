import type { SetupReport } from "#/modules/machines/enrollment";

type FailedReport = Extract<SetupReport, { outcome: "failed" }>;

export type SetupFailure = {
  readonly at: string;
  readonly step: FailedReport["failedStep"];
  readonly error: string;
  readonly blockers: readonly { readonly code: string; readonly message: string }[];
  readonly fix: typeof REPLACE_DOCKER | null;
};

export const REPLACE_DOCKER = "replace_docker" as const;

export function setupFailure(report: FailedReport, at: Date): SetupFailure {
  return {
    at: at.toISOString(),
    step: report.failedStep,
    error: report.error,
    blockers: report.blockers ?? [],
    fix: report.fix === REPLACE_DOCKER ? REPLACE_DOCKER : null,
  };
}
