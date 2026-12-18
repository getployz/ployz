import type { SetupReport } from "#/modules/machines/enrollment";

type FailedReport = Extract<SetupReport, { outcome: "failed" }>;

/** The latest failed run of the install line on one Server, as its setup report told Cloud. */
export type SetupFailure = {
  readonly at: string;
  readonly step: FailedReport["failedStep"];
  readonly error: string;
  readonly blockers: readonly { readonly code: string; readonly message: string }[];
  /** `replace_docker`: the same line with `--replace-docker` fixes every blocker. Other values are newer fixes. */
  readonly fix: string | null;
};

export const REPLACE_DOCKER = "replace_docker";

export function setupFailure(report: FailedReport, at: Date): SetupFailure {
  return {
    at: at.toISOString(),
    step: report.failedStep,
    error: report.error,
    blockers: report.blockers ?? [],
    fix: report.fix ?? null,
  };
}
